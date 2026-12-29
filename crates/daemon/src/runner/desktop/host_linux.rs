//! Linux Host / User Session CUA backend (`DesktopMode::Host`).
//!
//! Works across both **Wayland** and **X11** user sessions with automatic capability detection
//! and honest permission/tool diagnostics:
//! - **Capture**: native Wayland `ext-image-copy-capture` (wlroots/Sway/Hyprland/labwc/Niri) ->
//!   `grim` -> `spectacle` (KDE) -> `gnome-screenshot` -> XDG Desktop Portal Screenshot (via
//!   `zbus`) -> `maim` / `scrot` / `import` / `ffmpeg -f x11grab` (X11).
//! - **Input**: native Wayland virtual pointer/keyboard -> `ydotool` -> `xdotool` (X11) ->
//!   `wtype` (Wayland text/keys).
//! - **Windows**: `swaymsg`, `hyprctl`, `i3-msg`, `wmctrl`, `xdotool`.
//! - **Accessibility**: reads user's session AT-SPI2 bus (`AT_SPI_BUS_ADDRESS` or
//!   `org.a11y.Bus.GetAddress` on `DBUS_SESSION_BUS_ADDRESS`) using [`super::atspi`].
//! - **Clipboard**: `wl-copy`/`wl-paste` (Wayland) or `xclip`/`xsel` (X11).

use super::atspi::{self, A11y};
use super::coords::{Shot, TempImagePath, decode_shot};
use super::host::{HostA11yNode, HostBackend, HostWindow, MouseButton, WindowAction};
use super::keys::{self, Chord};
use super::wl;
use crate::capabilities::which;
use async_trait::async_trait;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use turnout_protocol::desktop::{DesktopPermission, HostDesktopStatusInfo};

#[derive(Clone, Debug, PartialEq, Eq)]
enum SessionKind {
    Wayland { socket: PathBuf },
    X11 { display: String },
    None,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CaptureTool {
    WaylandNative,
    Grim(PathBuf),
    Spectacle(PathBuf),
    GnomeScreenshot(PathBuf),
    PortalScreenshot,
    Maim(PathBuf),
    Scrot(PathBuf),
    Import(PathBuf),
    FfmpegX11(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum InputTool {
    WaylandNative,
    Ydotool(PathBuf),
    Xdotool(PathBuf),
    Wtype(PathBuf),
}

#[derive(Clone, Debug)]
struct Detected {
    session: SessionKind,
    capture: Option<CaptureTool>,
    input: Option<InputTool>,
    clipboard_read: Option<(PathBuf, Vec<&'static str>)>,
    clipboard_write: Option<(PathBuf, Vec<&'static str>)>,
    has_a11y_bus: bool,
    wayland_native_ok: bool,
}

fn wayland_socket_path() -> Option<PathBuf> {
    let wd = std::env::var_os("WAYLAND_DISPLAY")?;
    let p = PathBuf::from(&wd);
    if p.is_absolute() {
        return p.exists().then_some(p);
    }
    let rt = std::env::var_os("XDG_RUNTIME_DIR")?;
    let full = PathBuf::from(rt).join(wd);
    full.exists().then_some(full)
}

fn probe_wayland_native(socket: &Path) -> bool {
    wl::probe_globals(socket)
}

fn detect() -> Detected {
    let session = if let Some(socket) = wayland_socket_path() {
        SessionKind::Wayland { socket }
    } else if let Ok(display) = std::env::var("DISPLAY")
        && !display.trim().is_empty()
    {
        SessionKind::X11 { display }
    } else {
        SessionKind::None
    };

    let wayland_native_ok = match &session {
        SessionKind::Wayland { socket } => probe_wayland_native(socket),
        _ => false,
    };

    let has_dbus = std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some();
    let has_a11y_bus = std::env::var_os("AT_SPI_BUS_ADDRESS").is_some() || has_dbus;

    let capture = match &session {
        SessionKind::Wayland { .. } => {
            if wayland_native_ok {
                Some(CaptureTool::WaylandNative)
            } else if let Some(p) = which("grim") {
                Some(CaptureTool::Grim(p))
            } else if let Some(p) = which("spectacle") {
                Some(CaptureTool::Spectacle(p))
            } else if let Some(p) = which("gnome-screenshot") {
                Some(CaptureTool::GnomeScreenshot(p))
            } else if has_dbus {
                Some(CaptureTool::PortalScreenshot)
            } else {
                None
            }
        }
        SessionKind::X11 { .. } => which("maim")
            .map(CaptureTool::Maim)
            .or_else(|| which("scrot").map(CaptureTool::Scrot))
            .or_else(|| which("import").map(CaptureTool::Import))
            .or_else(|| which("ffmpeg").map(CaptureTool::FfmpegX11)),
        SessionKind::None => None,
    };

    let input = match &session {
        SessionKind::Wayland { .. } => {
            if wayland_native_ok {
                Some(InputTool::WaylandNative)
            } else if let Some(p) = which("ydotool") {
                Some(InputTool::Ydotool(p))
            } else if std::env::var_os("DISPLAY").is_some()
                && let Some(p) = which("xdotool")
            {
                Some(InputTool::Xdotool(p))
            } else {
                which("wtype").map(InputTool::Wtype)
            }
        }
        SessionKind::X11 { .. } => which("xdotool")
            .map(InputTool::Xdotool)
            .or_else(|| which("ydotool").map(InputTool::Ydotool)),
        SessionKind::None => None,
    };

    let (clipboard_read, clipboard_write) = match &session {
        SessionKind::Wayland { .. } => (
            which("wl-paste").map(|p| (p, vec!["--no-newline"])),
            which("wl-copy").map(|p| (p, vec![])),
        ),
        SessionKind::X11 { .. } => {
            if let Some(p) = which("xclip") {
                (
                    Some((p.clone(), vec!["-o", "-selection", "clipboard"])),
                    Some((p, vec!["-i", "-selection", "clipboard"])),
                )
            } else if let Some(p) = which("xsel") {
                (
                    Some((p.clone(), vec!["--clipboard", "--output"])),
                    Some((p, vec!["--clipboard", "--input"])),
                )
            } else {
                (None, None)
            }
        }
        SessionKind::None => (None, None),
    };

    Detected {
        session,
        capture,
        input,
        clipboard_read,
        clipboard_write,
        has_a11y_bus,
        wayland_native_ok,
    }
}

pub fn status() -> HostDesktopStatusInfo {
    let d = detect();
    status_from(&d)
}

fn status_from(d: &Detected) -> HostDesktopStatusInfo {
    let (backend, session_ok, session_detail) = match &d.session {
        SessionKind::Wayland { socket } => (
            "linux_wayland",
            true,
            format!("Wayland display at {}", socket.display()),
        ),
        SessionKind::X11 { display } => ("linux_x11", true, format!("X11 display {display}")),
        SessionKind::None => (
            "none",
            false,
            "No active Wayland (WAYLAND_DISPLAY) or X11 (DISPLAY) user session detected.".into(),
        ),
    };

    let cap_detail = match &d.capture {
        Some(CaptureTool::WaylandNative) => "Native Wayland ext-image-copy-capture".into(),
        Some(CaptureTool::Grim(p)) => format!("grim ({})", p.display()),
        Some(CaptureTool::Spectacle(p)) => format!("KDE Spectacle ({})", p.display()),
        Some(CaptureTool::GnomeScreenshot(p)) => format!("gnome-screenshot ({})", p.display()),
        Some(CaptureTool::PortalScreenshot) => "xdg-desktop-portal Screenshot (D-Bus)".into(),
        Some(CaptureTool::Maim(p)) => format!("maim ({})", p.display()),
        Some(CaptureTool::Scrot(p)) => format!("scrot ({})", p.display()),
        Some(CaptureTool::Import(p)) => format!("ImageMagick import ({})", p.display()),
        Some(CaptureTool::FfmpegX11(p)) => format!("ffmpeg x11grab ({})", p.display()),
        None => "Missing screenshot tool (install grim for Wayland, or maim/scrot for X11).".into(),
    };

    let in_detail = match &d.input {
        Some(InputTool::WaylandNative) => "Native Wayland virtual pointer & keyboard".into(),
        Some(InputTool::Ydotool(p)) => format!("ydotool ({})", p.display()),
        Some(InputTool::Xdotool(p)) => format!("xdotool ({})", p.display()),
        Some(InputTool::Wtype(p)) => format!(
            "wtype ({}) — keyboard only; install ydotool for Wayland pointer control",
            p.display()
        ),
        None => match d.session {
            SessionKind::Wayland { .. } => {
                "Missing Wayland input tool (compositor lacks virtual-pointer/keyboard; install ydotool + ydotoold)."
                    .into()
            }
            SessionKind::X11 { .. } => "Missing xdotool (or ydotool) for X11 mouse & keyboard control.".into(),
            SessionKind::None => "Requires an active graphical session.".into(),
        },
    };

    let permissions = vec![
        DesktopPermission {
            name: "Desktop session".into(),
            granted: session_ok,
            detail: session_detail,
        },
        DesktopPermission {
            name: "Screen capture".into(),
            granted: d.capture.is_some(),
            detail: cap_detail.clone(),
        },
        DesktopPermission {
            name: "Input control".into(),
            granted: d.input.is_some(),
            detail: in_detail.clone(),
        },
        DesktopPermission {
            name: "Accessibility (AT-SPI2)".into(),
            granted: d.has_a11y_bus,
            detail: if d.has_a11y_bus {
                "Session D-Bus / AT-SPI2 available for semantic UI tree inspection.".into()
            } else {
                "Optional: AT-SPI2 bus not detected (falls back to screenshots & coordinates)."
                    .into()
            },
        },
    ];

    let available = session_ok && d.capture.is_some() && d.input.is_some();
    let (summary, detail) = if available {
        (
            match d.session {
                SessionKind::Wayland { .. } => "Linux Wayland session".into(),
                SessionKind::X11 { .. } => "Linux X11 session".into(),
                SessionKind::None => "Unavailable".into(),
            },
            format!("Capture: {cap_detail}. Input: {in_detail}."),
        )
    } else if !session_ok {
        (
            "No display session".into(),
            "Start turnoutd inside your graphical desktop session (WAYLAND_DISPLAY or DISPLAY) to enable Host session CUA."
                .into(),
        )
    } else {
        (
            "Tools missing".into(),
            format!("Capture: {cap_detail} Input: {in_detail}"),
        )
    };

    HostDesktopStatusInfo {
        available,
        backend: backend.into(),
        summary,
        detail,
        permissions,
    }
}

pub fn open() -> anyhow::Result<Arc<dyn HostBackend>> {
    let d = detect();
    let st = status_from(&d);
    anyhow::ensure!(st.available, "Host desktop CUA is not ready: {}", st.detail);
    let native_wl = match (&d.session, d.wayland_native_ok) {
        (SessionKind::Wayland { socket }, true) => wl::Wl::connect(socket, (1920, 1080)).ok(),
        _ => None,
    };
    Ok(Arc::new(LinuxHostBackend {
        detected: d,
        wl: native_wl,
        screen_size: Mutex::new((1920, 1080)),
        a11y: tokio::sync::Mutex::new(None),
    }))
}

struct LinuxHostBackend {
    detected: Detected,
    wl: Option<wl::Wl>,
    screen_size: Mutex<(u32, u32)>,
    a11y: tokio::sync::Mutex<Option<A11y>>,
}

impl LinuxHostBackend {
    async fn capture_via_file(
        &self,
        bin: &Path,
        args: &[String],
        out_path: &Path,
    ) -> anyhow::Result<Shot> {
        let out = Command::new(bin).args(args).output().await?;
        anyhow::ensure!(
            out.status.success(),
            "{} failed: {}",
            bin.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
        let bytes = tokio::fs::read(out_path).await?;
        decode_shot(&bytes)
    }

    async fn capture_portal(&self) -> anyhow::Result<Shot> {
        // org.freedesktop.portal.Screenshot.Screenshot(parent_window="", options={interactive: false})
        // Subscribe to the precomputed Request path's `Response` signal BEFORE invoking Screenshot
        // so fast non-interactive responses are never raced/missed.
        let conn = zbus::Connection::session().await?;
        let unique = conn
            .unique_name()
            .ok_or_else(|| anyhow::anyhow!("D-Bus session connection has no unique name"))?
            .as_str()
            .to_owned();
        let token = format!("turnout_shot_{}", rand::random::<u32>());
        let req_path = portal_request_path(&unique, &token);
        let req_proxy = zbus::Proxy::new(
            &conn,
            "org.freedesktop.portal.Desktop",
            req_path.as_str(),
            "org.freedesktop.portal.Request",
        )
        .await?;
        use futures::StreamExt;
        let mut stream = req_proxy.receive_signal("Response").await?;

        let proxy = zbus::Proxy::new(
            &conn,
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.Screenshot",
        )
        .await?;
        let mut opts: std::collections::HashMap<&str, zbus::zvariant::Value<'_>> =
            std::collections::HashMap::new();
        opts.insert("handle_token", zbus::zvariant::Value::from(token.as_str()));
        opts.insert("interactive", zbus::zvariant::Value::from(false));
        let _: zbus::zvariant::OwnedObjectPath = proxy.call("Screenshot", &("", opts)).await?;

        let msg = tokio::time::timeout(Duration::from_secs(10), stream.next())
            .await
            .map_err(|_| anyhow::anyhow!("xdg-desktop-portal Screenshot timed out"))?
            .ok_or_else(|| anyhow::anyhow!("xdg-desktop-portal closed without responding"))?;
        let (code, results): (
            u32,
            std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
        ) = msg.body().deserialize()?;
        anyhow::ensure!(
            code == 0,
            "xdg-desktop-portal Screenshot denied or cancelled (code {code})"
        );
        let uri: String = results
            .get("uri")
            .and_then(|v| String::try_from(v.clone()).ok())
            .ok_or_else(|| anyhow::anyhow!("portal returned no screenshot uri"))?;
        let path = uri.strip_prefix("file://").unwrap_or(&uri);
        let bytes = tokio::fs::read(path).await?;
        let _ = tokio::fs::remove_file(path).await;
        decode_shot(&bytes)
    }

    async fn a11y_conn(&self) -> Option<A11y> {
        let mut guard = self.a11y.lock().await;
        if let Some(a) = guard.as_ref() {
            return Some(a.clone());
        }
        let addr = if let Ok(a) = std::env::var("AT_SPI_BUS_ADDRESS")
            && !a.trim().is_empty()
        {
            a
        } else {
            let session = zbus::Connection::session().await.ok()?;
            let proxy = zbus::Proxy::new(&session, "org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus")
                .await
                .ok()?;
            proxy.call::<_, _, String>("GetAddress", &()).await.ok()?
        };
        let a = A11y::connect(&addr).await.ok()?;
        *guard = Some(a.clone());
        Some(a)
    }
}

#[async_trait]
impl HostBackend for LinuxHostBackend {
    fn name(&self) -> &'static str {
        match self.detected.session {
            SessionKind::Wayland { .. } => "linux_wayland",
            SessionKind::X11 { .. } => "linux_x11",
            SessionKind::None => "none",
        }
    }

    async fn screenshot(&self) -> anyhow::Result<Shot> {
        let shot = match &self.detected.capture {
            Some(CaptureTool::WaylandNative) => {
                let wl = self
                    .wl
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("Wayland native connection unavailable"))?;
                let s = wl.run(|c| c.screenshot()).await?;
                Shot::from_rgb(s.width, s.height, s.rgb)
            }
            Some(CaptureTool::Grim(bin)) => {
                let out = Command::new(bin).args(["-t", "png", "-"]).output().await?;
                anyhow::ensure!(
                    out.status.success(),
                    "grim failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
                decode_shot(&out.stdout)?
            }
            Some(CaptureTool::Spectacle(bin)) => {
                let tmp = TempImagePath::png();
                let p = tmp.path().to_owned();
                self.capture_via_file(
                    bin,
                    &[
                        "-b".into(),
                        "-n".into(),
                        "-o".into(),
                        p.display().to_string(),
                    ],
                    &p,
                )
                .await?
            }
            Some(CaptureTool::GnomeScreenshot(bin)) => {
                let tmp = TempImagePath::png();
                let p = tmp.path().to_owned();
                self.capture_via_file(bin, &["-f".into(), p.display().to_string()], &p)
                    .await?
            }
            Some(CaptureTool::PortalScreenshot) => self.capture_portal().await?,
            Some(CaptureTool::Maim(bin)) => {
                let out = Command::new(bin).args(["-f", "png"]).output().await?;
                anyhow::ensure!(out.status.success(), "maim failed");
                decode_shot(&out.stdout)?
            }
            Some(CaptureTool::Scrot(bin)) => {
                let tmp = TempImagePath::png();
                let p = tmp.path().to_owned();
                self.capture_via_file(bin, &["-o".into(), p.display().to_string()], &p)
                    .await?
            }
            Some(CaptureTool::Import(bin)) => {
                let out = Command::new(bin)
                    .args(["-window", "root", "png:-"])
                    .output()
                    .await?;
                anyhow::ensure!(
                    out.status.success(),
                    "import failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
                decode_shot(&out.stdout)?
            }
            Some(CaptureTool::FfmpegX11(bin)) => {
                let disp = std::env::var("DISPLAY").unwrap_or_else(|_| ":0".into());
                let out = Command::new(bin)
                    .args([
                        "-loglevel",
                        "error",
                        "-f",
                        "x11grab",
                        "-i",
                        &disp,
                        "-frames:v",
                        "1",
                        "-f",
                        "image2pipe",
                        "-vcodec",
                        "png",
                        "-",
                    ])
                    .output()
                    .await?;
                anyhow::ensure!(out.status.success(), "ffmpeg x11grab failed");
                decode_shot(&out.stdout)?
            }
            None => anyhow::bail!("no screen capture backend available on this Linux session"),
        };
        *self.screen_size.lock().unwrap() = (shot.logical_width, shot.logical_height);
        if let Some(wl) = &self.wl {
            let sz = (shot.logical_width, shot.logical_height);
            let _ = wl
                .run(move |c| {
                    c.size = sz;
                    Ok(())
                })
                .await;
        }
        Ok(shot)
    }

    async fn windows(&self) -> anyhow::Result<Vec<HostWindow>> {
        // 1. Sway / i3 IPC when available.
        if let Ok(sock) = std::env::var("SWAYSOCK")
            && !sock.is_empty()
        {
            let ipc = super::sway::Ipc::new(Path::new(&sock));
            if let Ok(wins) = ipc.windows().await {
                return Ok(wins
                    .into_iter()
                    .map(|w| HostWindow {
                        id: w.id,
                        app: w.app,
                        title: w.title,
                        pid: w.pid,
                        rect: w.rect,
                        focused: w.focused,
                    })
                    .collect());
            }
        }
        // 2. Hyprland (`hyprctl clients -j`).
        if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some()
            && let Some(hyprctl) = which("hyprctl")
            && let Ok(out) = Command::new(hyprctl).args(["clients", "-j"]).output().await
            && out.status.success()
        {
            return Ok(parse_hyprctl_clients(&out.stdout));
        }
        // 3. X11 via `wmctrl -lGp`.
        if let Some(wmctrl) = which("wmctrl")
            && let Ok(out) = Command::new(wmctrl).args(["-lGp"]).output().await
            && out.status.success()
        {
            let active = active_x11_window_id().await;
            return Ok(parse_wmctrl(&String::from_utf8_lossy(&out.stdout), active));
        }
        // 4. Fallback: AT-SPI2 top-level windows.
        if let Some(a11y) = self.a11y_conn().await
            && let Ok(wins) = a11y.windows().await
        {
            return Ok(wins
                .into_iter()
                .enumerate()
                .map(|(i, w)| HostWindow {
                    id: (i + 1) as i64,
                    app: w.app,
                    title: w.root.name.clone(),
                    pid: w.pid,
                    rect: (0, 0, 0, 0),
                    focused: w.root.has(atspi::state::ACTIVE),
                })
                .collect());
        }
        Ok(vec![])
    }

    async fn accessibility_tree(
        &self,
        window_id: Option<i64>,
    ) -> anyhow::Result<Vec<HostA11yNode>> {
        let Some(a11y) = self.a11y_conn().await else {
            return Ok(vec![]);
        };
        let wins = a11y.windows().await?;
        let target_pid = if let Some(id) = window_id {
            self.windows()
                .await
                .ok()
                .and_then(|ws| ws.into_iter().find(|w| w.id == id))
                .and_then(|w| w.pid)
        } else {
            None
        };
        let mut out = Vec::new();
        for w in wins {
            if let Some(pid) = target_pid
                && w.pid != Some(pid)
            {
                continue;
            }
            out.push(convert_atspi(&w.root));
        }
        Ok(out)
    }

    async fn mouse_move(&self, x: f64, y: f64) -> anyhow::Result<()> {
        match &self.detected.input {
            Some(InputTool::WaylandNative) => {
                let wl = self.wl.as_ref().ok_or_else(|| anyhow::anyhow!("no wl"))?;
                wl.run(move |c| {
                    c.move_to(x, y)?;
                    c.sync()
                })
                .await
            }
            Some(InputTool::Xdotool(bin)) => {
                run_ok(
                    bin,
                    &[
                        "mousemove".into(),
                        "--sync".into(),
                        format!("{}", x.round() as i32),
                        format!("{}", y.round() as i32),
                    ],
                )
                .await
            }
            Some(InputTool::Ydotool(bin)) => {
                run_ok(
                    bin,
                    &[
                        "mousemove".into(),
                        "--absolute".into(),
                        "-x".into(),
                        format!("{}", x.round() as i32),
                        "-y".into(),
                        format!("{}", y.round() as i32),
                    ],
                )
                .await
            }
            Some(InputTool::Wtype(_)) => {
                anyhow::bail!(
                    "wtype only supports keyboard input; install ydotool for mouse control"
                )
            }
            None => anyhow::bail!("no input backend available"),
        }
    }

    async fn mouse_button(
        &self,
        x: f64,
        y: f64,
        button: MouseButton,
        down: bool,
        mods: u32,
    ) -> anyhow::Result<()> {
        match &self.detected.input {
            Some(InputTool::WaylandNative) => {
                let wl = self.wl.as_ref().ok_or_else(|| anyhow::anyhow!("no wl"))?;
                let code = wl_button(button);
                wl.run(move |c| {
                    c.move_to(x, y)?;
                    if mods != 0 {
                        c.hold(mods)?;
                    }
                    c.button(code, down)?;
                    if !down && mods != 0 {
                        c.hold(0)?;
                    }
                    c.sync()
                })
                .await
            }
            Some(InputTool::Xdotool(bin)) => {
                self.mouse_move(x, y).await?;
                let verb = if down { "mousedown" } else { "mouseup" };
                let mod_keys = xdotool_mod_names(mods);
                if down && !mod_keys.is_empty() {
                    let mut args = vec!["keydown".into()];
                    args.extend(mod_keys.iter().map(|s| (*s).to_owned()));
                    run_ok(bin, &args).await?;
                }
                let res = run_ok(bin, &[verb.into(), x11_button(button).to_string()]).await;
                if (!down || res.is_err()) && !mod_keys.is_empty() {
                    let mut args = vec!["keyup".into()];
                    args.extend(mod_keys.iter().rev().map(|s| (*s).to_owned()));
                    let _ = run_ok(bin, &args).await;
                }
                res
            }
            Some(InputTool::Ydotool(bin)) => {
                self.mouse_move(x, y).await?;
                let mod_codes = ydotool_mod_codes(mods);
                if down && !mod_codes.is_empty() {
                    let mut args = vec!["key".into()];
                    args.extend(mod_codes.iter().map(|c| format!("{c}:1")));
                    run_ok(bin, &args).await?;
                }
                let code = ydotool_button(button, down);
                let res = run_ok(bin, &["click".into(), format!("0x{code:02X}")]).await;
                if (!down || res.is_err()) && !mod_codes.is_empty() {
                    let mut args = vec!["key".into()];
                    args.extend(mod_codes.iter().rev().map(|c| format!("{c}:0")));
                    let _ = run_ok(bin, &args).await;
                }
                res
            }
            _ => anyhow::bail!("mouse input requires Wayland virtual-pointer, xdotool, or ydotool"),
        }
    }

    async fn click(
        &self,
        x: f64,
        y: f64,
        button: MouseButton,
        count: u32,
        mods: u32,
    ) -> anyhow::Result<()> {
        match &self.detected.input {
            Some(InputTool::WaylandNative) => {
                let wl = self.wl.as_ref().ok_or_else(|| anyhow::anyhow!("no wl"))?;
                let code = wl_button(button);
                wl.run(move |c| {
                    c.move_to(x, y)?;
                    if mods != 0 {
                        c.hold(mods)?;
                    }
                    for _ in 0..count {
                        c.button(code, true)?;
                        c.button(code, false)?;
                    }
                    if mods != 0 {
                        c.hold(0)?;
                    }
                    c.sync()
                })
                .await
            }
            Some(InputTool::Xdotool(bin)) => {
                self.mouse_move(x, y).await?;
                let mod_keys = xdotool_mod_names(mods);
                if !mod_keys.is_empty() {
                    let mut args = vec!["keydown".into()];
                    args.extend(mod_keys.iter().map(|s| (*s).to_owned()));
                    run_ok(bin, &args).await?;
                }
                let res = run_ok(
                    bin,
                    &[
                        "click".into(),
                        "--repeat".into(),
                        count.to_string(),
                        "--delay".into(),
                        "40".into(),
                        x11_button(button).to_string(),
                    ],
                )
                .await;
                if !mod_keys.is_empty() {
                    let mut args = vec!["keyup".into()];
                    args.extend(mod_keys.iter().rev().map(|s| (*s).to_owned()));
                    let _ = run_ok(bin, &args).await;
                }
                res
            }
            Some(InputTool::Ydotool(bin)) => {
                self.mouse_move(x, y).await?;
                let mod_codes = ydotool_mod_codes(mods);
                if !mod_codes.is_empty() {
                    let mut args = vec!["key".into()];
                    args.extend(mod_codes.iter().map(|c| format!("{c}:1")));
                    run_ok(bin, &args).await?;
                }
                let code = ydotool_click(button);
                let res = run_ok(
                    bin,
                    &[
                        "click".into(),
                        "--repeat".into(),
                        count.to_string(),
                        format!("0x{code:02X}"),
                    ],
                )
                .await;
                if !mod_codes.is_empty() {
                    let mut args = vec!["key".into()];
                    args.extend(mod_codes.iter().rev().map(|c| format!("{c}:0")));
                    let _ = run_ok(bin, &args).await;
                }
                res
            }
            _ => anyhow::bail!("click requires Wayland virtual-pointer, xdotool, or ydotool"),
        }
    }

    async fn drag(
        &self,
        from: (f64, f64),
        to: (f64, f64),
        button: MouseButton,
        mods: u32,
        steps: u32,
    ) -> anyhow::Result<()> {
        self.mouse_button(from.0, from.1, button, true, mods)
            .await?;
        for i in 1..=steps {
            let t = f64::from(i) / f64::from(steps);
            self.mouse_move(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t)
                .await?;
            tokio::time::sleep(Duration::from_millis(8)).await;
        }
        self.mouse_button(to.0, to.1, button, false, mods).await
    }

    async fn scroll(&self, x: f64, y: f64, dx: i32, dy: i32) -> anyhow::Result<()> {
        match &self.detected.input {
            Some(InputTool::WaylandNative) => {
                let wl = self.wl.as_ref().ok_or_else(|| anyhow::anyhow!("no wl"))?;
                wl.run(move |c| {
                    c.move_to(x, y)?;
                    c.wheel(dx, dy)?;
                    c.sync()
                })
                .await
            }
            Some(InputTool::Xdotool(bin)) => {
                self.mouse_move(x, y).await?;
                if dy != 0 {
                    let btn = if dy > 0 { "5" } else { "4" };
                    run_ok(
                        bin,
                        &[
                            "click".into(),
                            "--repeat".into(),
                            dy.unsigned_abs().to_string(),
                            btn.into(),
                        ],
                    )
                    .await?;
                }
                if dx != 0 {
                    let btn = if dx > 0 { "7" } else { "6" };
                    run_ok(
                        bin,
                        &[
                            "click".into(),
                            "--repeat".into(),
                            dx.unsigned_abs().to_string(),
                            btn.into(),
                        ],
                    )
                    .await?;
                }
                Ok(())
            }
            Some(InputTool::Ydotool(bin)) => {
                self.mouse_move(x, y).await?;
                run_ok(
                    bin,
                    &[
                        "mousemove".into(),
                        "--wheel".into(),
                        "-x".into(),
                        dx.to_string(),
                        "-y".into(),
                        (-dy).to_string(),
                    ],
                )
                .await
            }
            _ => anyhow::bail!("scroll requires Wayland virtual-pointer, xdotool, or ydotool"),
        }
    }

    async fn type_text(&self, text: &str) -> anyhow::Result<()> {
        match &self.detected.input {
            Some(InputTool::WaylandNative) => {
                let wl = self.wl.as_ref().ok_or_else(|| anyhow::anyhow!("no wl"))?;
                let t = text.to_owned();
                wl.run(move |c| c.type_text(&t)).await
            }
            Some(InputTool::Xdotool(bin)) => {
                run_ok(
                    bin,
                    &[
                        "type".into(),
                        "--clearmodifiers".into(),
                        "--delay".into(),
                        "12".into(),
                        "--".into(),
                        text.to_owned(),
                    ],
                )
                .await
            }
            Some(InputTool::Ydotool(bin)) => {
                run_ok(bin, &["type".into(), "--".into(), text.to_owned()]).await
            }
            Some(InputTool::Wtype(bin)) => run_ok(bin, &["--".into(), text.to_owned()]).await,
            None => anyhow::bail!("no input backend available"),
        }
    }

    async fn key_chord(&self, chord: &Chord) -> anyhow::Result<()> {
        match &self.detected.input {
            Some(InputTool::WaylandNative) => {
                let wl = self.wl.as_ref().ok_or_else(|| anyhow::anyhow!("no wl"))?;
                let c = chord.clone();
                wl.run(move |ctx| {
                    ctx.chord(&c)?;
                    ctx.sync()
                })
                .await
            }
            Some(InputTool::Xdotool(bin)) => {
                let spec = xdotool_chord(chord);
                run_ok(bin, &["key".into(), "--clearmodifiers".into(), spec]).await
            }
            Some(InputTool::Wtype(bin)) => {
                let mut args = Vec::new();
                for (bit, name) in [
                    (keys::CONTROL, "ctrl"),
                    (keys::SHIFT, "shift"),
                    (keys::ALT, "alt"),
                    (keys::SUPER, "logo"),
                ] {
                    if chord.mods & bit != 0 {
                        args.push("-M".into());
                        args.push(name.into());
                    }
                }
                args.push("-k".into());
                args.push(chord.sym.clone());
                run_ok(bin, &args).await
            }
            Some(InputTool::Ydotool(bin)) => {
                let codes = ydotool_chord_codes(chord)?;
                let mut args = vec!["key".into()];
                for &c in &codes {
                    args.push(format!("{c}:1"));
                }
                for &c in codes.iter().rev() {
                    args.push(format!("{c}:0"));
                }
                run_ok(bin, &args).await
            }
            None => anyhow::bail!("no input backend available"),
        }
    }

    async fn window_action(&self, win: &HostWindow, action: WindowAction) -> anyhow::Result<()> {
        if let Ok(sock) = std::env::var("SWAYSOCK")
            && !sock.is_empty()
        {
            let ipc = super::sway::Ipc::new(Path::new(&sock));
            let cmd = match action {
                WindowAction::Focus => "focus".to_owned(),
                WindowAction::Close => "kill".to_owned(),
                WindowAction::Maximize => "fullscreen enable".to_owned(),
                WindowAction::Move { x, y } => format!("move position {x} {y}"),
                WindowAction::Resize { width, height } => format!("resize set {width} {height}"),
            };
            return ipc.run(&format!("[con_id={}] {cmd}", win.id)).await;
        }
        if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some()
            && let Some(hyprctl) = which("hyprctl")
        {
            let addr = format!("address:0x{:x}", win.id);
            let args: Vec<String> = match action {
                WindowAction::Focus => vec!["dispatch".into(), "focuswindow".into(), addr],
                WindowAction::Close => vec!["dispatch".into(), "closewindow".into(), addr],
                WindowAction::Maximize => {
                    run_ok(&hyprctl, &["dispatch".into(), "focuswindow".into(), addr]).await?;
                    vec!["dispatch".into(), "fullscreen".into(), "1".into()]
                }
                WindowAction::Move { x, y } => vec![
                    "dispatch".into(),
                    "movewindowpixel".into(),
                    format!("exact {x} {y},{addr}"),
                ],
                WindowAction::Resize { width, height } => vec![
                    "dispatch".into(),
                    "resizewindowpixel".into(),
                    format!("exact {width} {height},{addr}"),
                ],
            };
            return run_ok(&hyprctl, &args).await;
        }
        if let Some(xdotool) = which("xdotool") {
            let wid = win.id.to_string();
            let args: Vec<String> = match action {
                WindowAction::Focus => vec!["windowactivate".into(), "--sync".into(), wid],
                WindowAction::Close => vec!["windowclose".into(), wid],
                WindowAction::Move { x, y } => {
                    vec!["windowmove".into(), wid, x.to_string(), y.to_string()]
                }
                WindowAction::Resize { width, height } => vec![
                    "windowsize".into(),
                    wid,
                    width.to_string(),
                    height.to_string(),
                ],
                WindowAction::Maximize => {
                    if let Some(wmctrl) = which("wmctrl") {
                        return run_ok(
                            &wmctrl,
                            &[
                                "-i".into(),
                                "-r".into(),
                                format!("0x{:x}", win.id),
                                "-b".into(),
                                "add,maximized_vert,maximized_horz".into(),
                            ],
                        )
                        .await;
                    }
                    vec!["windowactivate".into(), wid]
                }
            };
            return run_ok(&xdotool, &args).await;
        }
        anyhow::bail!(
            "no window control tool (swaymsg, hyprctl, xdotool) available on this session"
        )
    }

    async fn clipboard_read(&self) -> anyhow::Result<String> {
        let Some((bin, args)) = &self.detected.clipboard_read else {
            anyhow::bail!(
                "no clipboard tool found (install wl-clipboard for Wayland or xclip for X11)"
            );
        };
        let out = Command::new(bin).args(args).output().await?;
        if !out.status.success() {
            return Ok(String::new());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    async fn clipboard_write(&self, text: &str) -> anyhow::Result<()> {
        let Some((bin, args)) = &self.detected.clipboard_write else {
            anyhow::bail!(
                "no clipboard tool found (install wl-clipboard for Wayland or xclip for X11)"
            );
        };
        let mut child = Command::new(bin)
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes()).await?;
        }
        let status = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
        match status {
            Ok(Ok(s)) if s.success() => Ok(()),
            // wl-copy forks into background to serve selection, so timeout/exit 0 both mean ok.
            Err(_) => Ok(()),
            Ok(Ok(s)) => anyhow::bail!("clipboard write exited with {s}"),
            Ok(Err(e)) => Err(e.into()),
        }
    }
}

async fn run_ok(bin: &Path, args: &[String]) -> anyhow::Result<()> {
    let out = Command::new(bin).args(args).output().await?;
    anyhow::ensure!(
        out.status.success(),
        "{} {:?} failed: {}",
        bin.display(),
        args,
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(())
}

fn wl_button(b: MouseButton) -> u32 {
    match b {
        MouseButton::Left => wl::BTN_LEFT,
        MouseButton::Right => wl::BTN_RIGHT,
        MouseButton::Middle => wl::BTN_MIDDLE,
    }
}

fn x11_button(b: MouseButton) -> u8 {
    match b {
        MouseButton::Left => 1,
        MouseButton::Middle => 2,
        MouseButton::Right => 3,
    }
}

fn ydotool_button(b: MouseButton, down: bool) -> u8 {
    let base = match b {
        MouseButton::Left => 0x00,
        MouseButton::Right => 0x01,
        MouseButton::Middle => 0x02,
    };
    base | if down { 0x40 } else { 0x80 }
}

fn ydotool_click(b: MouseButton) -> u8 {
    match b {
        MouseButton::Left => 0xC0,
        MouseButton::Right => 0xC1,
        MouseButton::Middle => 0xC2,
    }
}

fn portal_request_path(unique_name: &str, token: &str) -> String {
    let sender = unique_name.trim_start_matches(':').replace('.', "_");
    format!("/org/freedesktop/portal/desktop/request/{sender}/{token}")
}

fn xdotool_mod_names(mods: u32) -> Vec<&'static str> {
    let mut out = Vec::new();
    if mods & keys::CONTROL != 0 {
        out.push("Control_L");
    }
    if mods & keys::SHIFT != 0 {
        out.push("Shift_L");
    }
    if mods & keys::ALT != 0 {
        out.push("Alt_L");
    }
    if mods & keys::SUPER != 0 {
        out.push("Super_L");
    }
    out
}

fn ydotool_mod_codes(mods: u32) -> Vec<u32> {
    let mut out = Vec::new();
    if mods & keys::CONTROL != 0 {
        out.push(29);
    }
    if mods & keys::SHIFT != 0 {
        out.push(42);
    }
    if mods & keys::ALT != 0 {
        out.push(56);
    }
    if mods & keys::SUPER != 0 {
        out.push(125);
    }
    out
}

fn xdotool_chord(chord: &Chord) -> String {
    let mut parts = Vec::new();
    if chord.mods & keys::CONTROL != 0 {
        parts.push("ctrl".to_owned());
    }
    if chord.mods & keys::SHIFT != 0 {
        parts.push("shift".to_owned());
    }
    if chord.mods & keys::ALT != 0 {
        parts.push("alt".to_owned());
    }
    if chord.mods & keys::SUPER != 0 {
        parts.push("super".to_owned());
    }
    let key = if let Some(hex) = chord.sym.strip_prefix('U')
        && let Ok(cp) = u32::from_str_radix(hex, 16)
        && let Some(ch) = char::from_u32(cp)
        && ch.is_ascii_alphanumeric()
    {
        ch.to_string()
    } else {
        chord.sym.clone()
    };
    parts.push(key);
    parts.join("+")
}

/// Linux evdev keycodes for `ydotool key`.
fn ydotool_chord_codes(chord: &Chord) -> anyhow::Result<Vec<u32>> {
    let mut codes = Vec::new();
    if chord.mods & keys::CONTROL != 0 {
        codes.push(29); // KEY_LEFTCTRL
    }
    if chord.mods & keys::SHIFT != 0 {
        codes.push(42); // KEY_LEFTSHIFT
    }
    if chord.mods & keys::ALT != 0 {
        codes.push(56); // KEY_LEFTALT
    }
    if chord.mods & keys::SUPER != 0 {
        codes.push(125); // KEY_LEFTMETA
    }
    let k = match chord.sym.as_str() {
        "Return" => 28,
        "Escape" => 1,
        "BackSpace" => 14,
        "Tab" => 15,
        "space" => 57,
        "Delete" => 111,
        "Home" => 102,
        "End" => 107,
        "Prior" => 104,
        "Next" => 109,
        "Up" => 103,
        "Down" => 108,
        "Left" => 105,
        "Right" => 106,
        s => {
            if let Some(hex) = s.strip_prefix('U')
                && let Ok(cp) = u32::from_str_radix(hex, 16)
                && let Some(ch) = char::from_u32(cp)
                && let Some(ev) = ascii_evdev(ch)
            {
                ev
            } else {
                anyhow::bail!("ydotool key mapping unsupported for {s:?}");
            }
        }
    };
    codes.push(k);
    Ok(codes)
}

fn ascii_evdev(c: char) -> Option<u32> {
    Some(match c.to_ascii_lowercase() {
        '1' => 2,
        '2' => 3,
        '3' => 4,
        '4' => 5,
        '5' => 6,
        '6' => 7,
        '7' => 8,
        '8' => 9,
        '9' => 10,
        '0' => 11,
        '-' => 12,
        '=' => 13,
        'q' => 16,
        'w' => 17,
        'e' => 18,
        'r' => 19,
        't' => 20,
        'y' => 21,
        'u' => 22,
        'i' => 23,
        'o' => 24,
        'p' => 25,
        'a' => 30,
        's' => 31,
        'd' => 32,
        'f' => 33,
        'g' => 34,
        'h' => 35,
        'j' => 36,
        'k' => 37,
        'l' => 38,
        'z' => 44,
        'x' => 45,
        'c' => 46,
        'v' => 47,
        'b' => 48,
        'n' => 49,
        'm' => 50,
        _ => return None,
    })
}

async fn active_x11_window_id() -> Option<i64> {
    let bin = which("xdotool")?;
    let out = Command::new(bin)
        .arg("getactivewindow")
        .output()
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

fn convert_atspi(n: &atspi::Node) -> HostA11yNode {
    let mut states = Vec::new();
    if n.has(atspi::state::FOCUSED) {
        states.push("focused".into());
    }
    if n.has(atspi::state::CHECKED) {
        states.push("checked".into());
    }
    HostA11yNode {
        role: n.role.clone(),
        name: n.name.clone(),
        value: n.value.clone(),
        states,
        rect: None,
        children: n.children.iter().map(convert_atspi).collect(),
    }
}

/// Parse `wmctrl -lGp` lines into [`HostWindow`] entries.
pub fn parse_wmctrl(stdout: &str, active_id: Option<i64>) -> Vec<HostWindow> {
    let mut wins = Vec::new();
    for line in stdout.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 8 {
            continue;
        }
        let id = i64::from_str_radix(parts[0].trim_start_matches("0x"), 16).unwrap_or(0);
        if id == 0 {
            continue;
        }
        let pid = parts[2].parse::<u32>().ok().filter(|&p| p > 0);
        let x = parts[3].parse().unwrap_or(0);
        let y = parts[4].parse().unwrap_or(0);
        let w = parts[5].parse().unwrap_or(0);
        let h = parts[6].parse().unwrap_or(0);
        let title = parts[8..].join(" ");
        wins.push(HostWindow {
            id,
            app: parts[7].to_owned(),
            title,
            pid,
            rect: (x, y, w, h),
            focused: active_id == Some(id),
        });
    }
    wins
}

/// Parse `hyprctl clients -j` JSON output into [`HostWindow`] entries.
pub fn parse_hyprctl_clients(bytes: &[u8]) -> Vec<HostWindow> {
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return vec![];
    };
    let Some(arr) = val.as_array() else {
        return vec![];
    };
    arr.iter()
        .filter_map(|c| {
            let addr = c["address"].as_str()?.trim_start_matches("0x");
            let id = i64::from_str_radix(addr, 16).ok()?;
            let at = c["at"].as_array()?;
            let size = c["size"].as_array()?;
            Some(HostWindow {
                id,
                app: c["class"].as_str().unwrap_or_default().to_owned(),
                title: c["title"].as_str().unwrap_or_default().to_owned(),
                pid: c["pid"].as_u64().map(|p| p as u32),
                rect: (
                    at.first()?.as_i64()? as i32,
                    at.get(1)?.as_i64()? as i32,
                    size.first()?.as_i64()? as i32,
                    size.get(1)?.as_i64()? as i32,
                ),
                focused: c["focusHistoryID"].as_i64() == Some(0),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_wmctrl_and_hyprctl_windows() {
        let sample = "0x02a00007  0 12345  100  80 1200  800 hostbox Firefox — Turnout\n\
                      0x03c00001  0 9999   0    0  800   600 hostbox Alacritty\n";
        let wins = parse_wmctrl(sample, Some(0x02a00007));
        assert_eq!(wins.len(), 2);
        assert_eq!(wins[0].id, 0x02a00007);
        assert_eq!(wins[0].pid, Some(12345));
        assert_eq!(wins[0].rect, (100, 80, 1200, 800));
        assert_eq!(wins[0].title, "Firefox — Turnout");
        assert!(wins[0].focused);
        assert!(!wins[1].focused);

        let hypr = br#"[{"address":"0x55aa","at":[10,20],"size":[900,600],"class":"kitty","title":"zsh","pid":42,"focusHistoryID":0}]"#;
        let hwins = parse_hyprctl_clients(hypr);
        assert_eq!(hwins.len(), 1);
        assert_eq!(hwins[0].id, 0x55aa);
        assert_eq!(hwins[0].app, "kitty");
        assert_eq!(hwins[0].rect, (10, 20, 900, 600));
        assert!(hwins[0].focused);
    }

    #[test]
    fn maps_xdotool_and_ydotool_chords() {
        let c = keys::chord("ctrl+shift+p").unwrap();
        assert_eq!(xdotool_chord(&c), "ctrl+shift+p");
        assert_eq!(ydotool_chord_codes(&c).unwrap(), vec![29, 42, 25]);
        assert_eq!(
            xdotool_mod_names(keys::CONTROL | keys::ALT),
            vec!["Control_L", "Alt_L"]
        );
        assert_eq!(ydotool_mod_codes(keys::SHIFT | keys::SUPER), vec![42, 125]);
        assert_eq!(
            portal_request_path(":1.42", "turnout_shot_7"),
            "/org/freedesktop/portal/desktop/request/1_42/turnout_shot_7"
        );
    }
}
