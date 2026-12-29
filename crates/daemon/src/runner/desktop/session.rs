//! The programs of a chat's screen: finding them, their configuration, and starting them.
//!
//! One screen = a D-Bus session bus of its own (also its accessibility bus), sway headless on
//! pixman, `at-spi2-registryd` on that bus, and wayvnc on a unix socket while somebody watches.
//! All of them run in one process group with a private `XDG_RUNTIME_DIR` and `HOME`.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// Programs needed for a screen; `xwayland`, `registryd` and `swaybar` make it better but aren't needed.
#[derive(Clone, Debug, PartialEq)]
pub struct Programs {
    pub sway: PathBuf,
    pub swaybar: Option<PathBuf>,
    pub wayvnc: PathBuf,
    pub dbus_daemon: PathBuf,
    /// X11 apps; without it they don't start.
    pub xwayland: Option<PathBuf>,
    /// The accessibility registry; without it there is no tree, only pixels.
    pub registryd: Option<PathBuf>,
}

/// Where `at-spi2-registryd` is outside `PATH` (it lives in `libexec`).
const LIBEXEC: &[&str] = &[
    "/usr/libexec",
    "/usr/lib/at-spi2-core",
    "/usr/lib/x86_64-linux-gnu/at-spi2-core",
    "/usr/lib/aarch64-linux-gnu/at-spi2-core",
    "/usr/lib/at-spi2",
];

/// The programs: in `tools` (setting `TURNOUT_DESKTOP_TOOLS`) first, then on `PATH`. `Err` names
/// what is missing.
pub fn find(tools: Option<&Path>, path: Option<&std::ffi::OsStr>) -> Result<Programs, String> {
    let mut dirs: Vec<PathBuf> = tools
        .map(|t| vec![t.join("bin"), t.to_owned()])
        .unwrap_or_default();
    if let Some(p) = path {
        dirs.extend(std::env::split_paths(p));
    }
    let look = |name: &str| dirs.iter().map(|d| d.join(name)).find(|p| executable(p));
    let mut missing = vec![];
    let mut need = |name: &str| {
        let p = look(name);
        if p.is_none() {
            missing.push(name.to_owned());
        }
        p
    };
    let (sway, wayvnc, dbus_daemon) = (need("sway"), need("wayvnc"), need("dbus-daemon"));
    let (Some(sway), Some(wayvnc), Some(dbus_daemon)) = (sway, wayvnc, dbus_daemon) else {
        return Err(missing.join(", "));
    };
    // `libexec` beside every folder searched (Nix puts the package's `libexec` there), then the
    // distributions' places.
    let registryd = look("at-spi2-registryd").or_else(|| {
        dirs.iter()
            .filter_map(|d| d.parent().map(|p| p.join("libexec")))
            .chain(LIBEXEC.iter().map(PathBuf::from))
            .map(|d| d.join("at-spi2-registryd"))
            .find(|p| executable(p))
    });
    let swaybar = sway
        .parent()
        .map(|d| d.join("swaybar"))
        .filter(|p| executable(p))
        .or_else(|| look("swaybar"));
    Ok(Programs {
        sway,
        swaybar,
        wayvnc,
        dbus_daemon,
        xwayland: look("Xwayland"),
        registryd,
    })
}

fn executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// The files of one screen.
#[derive(Clone, Debug)]
pub struct Paths {
    /// Its `XDG_RUNTIME_DIR` (0700): sockets.
    pub rt: PathBuf,
    /// Its `HOME`.
    pub home: PathBuf,
}

impl Paths {
    pub fn wayland(&self) -> PathBuf {
        self.rt.join("wayland-1")
    }
    pub fn bus(&self) -> PathBuf {
        self.rt.join("bus")
    }
    pub fn sway_ipc(&self) -> PathBuf {
        self.rt.join("sway")
    }
    pub fn vnc(&self) -> PathBuf {
        self.rt.join("vnc")
    }
    /// Where sway writes the X display it gave Xwayland.
    pub fn display_file(&self) -> PathBuf {
        self.rt.join("display")
    }
    /// One-line status text written by the daemon and read by swaybar.
    pub fn bar_status_file(&self) -> PathBuf {
        self.rt.join("bar_status")
    }
    pub fn bus_address(&self) -> String {
        format!("unix:path={}", self.bus().display())
    }
}

/// Format the one-line text displayed in sway's top status bar.
pub fn format_bar_status(state: &turnout_protocol::desktop::DesktopState) -> String {
    let size = if state.scale > 1 {
        format!("{}x{} ({}x)", state.width, state.height, state.scale)
    } else {
        format!("{}x{}", state.width, state.height)
    };
    let n = state.windows.len();
    let wins = if n == 1 {
        "1 window".to_owned()
    } else {
        format!("{n} windows")
    };
    let focused = state
        .windows
        .iter()
        .find(|w| w.focused)
        .or_else(|| state.windows.last())
        .map(|w| {
            let label = match (w.title.trim(), w.app.trim()) {
                ("", "") => "untitled".to_owned(),
                (t, "") => t.to_owned(),
                ("", a) => a.to_owned(),
                (t, a) if t.eq_ignore_ascii_case(a) => t.to_owned(),
                (t, a) => format!("{t} ({a})"),
            };
            // Keep the status bar crisp even for very long window titles.
            if label.chars().count() > 64 {
                let head: String = label.chars().take(63).collect();
                format!("{head}…")
            } else {
                label
            }
        });
    let mut parts = vec!["Turnout".to_owned(), size, wins];
    if state.taken_over {
        parts.push("Taken over".to_owned());
    }
    if let Some(f) = focused {
        parts.push(f);
    }
    parts.join("  |  ")
}

/// Variables of every process of a chat with a screen: GUI apps it starts open there. Set before
/// the screen exists (the paths are fixed), so an app started too early fails to connect rather
/// than open on the user's desktop. `DBUS_SESSION_BUS_ADDRESS` is left alone so agents (`agy`,
/// `copilot`) and tools can reach the user's keyring (`org.freedesktop.secrets`); `desktop_windows`
/// names the screen's bus for apps that need it (Qt/Chromium accessibility, single-instance apps).
pub fn app_env(p: &Paths) -> Vec<(String, String)> {
    [
        ("WAYLAND_DISPLAY", p.wayland().display().to_string()),
        // One bus is also the accessibility bus: apps and the registry meet there.
        ("AT_SPI_BUS_ADDRESS", p.bus_address()),
        ("NO_AT_BRIDGE", "0".into()),
        ("GTK_A11Y", "atspi".into()),
        ("QT_LINUX_ACCESSIBILITY_ALWAYS_ON", "1".into()),
        ("ACCESSIBILITY_ENABLED", "1".into()),
        // No GPU: GTK 4 draws nothing with GL on pixman, Chromium needs software GL.
        ("GSK_RENDERER", "cairo".into()),
        ("LIBGL_ALWAYS_SOFTWARE", "1".into()),
        ("QT_QPA_PLATFORM", "wayland".into()),
        ("GDK_BACKEND", "wayland".into()),
        ("ELECTRON_OZONE_PLATFORM_HINT", "wayland".into()),
        ("GTK_USE_PORTAL", "0".into()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect()
}

/// Variables for a standalone GUI application launched in a headless Sway screen (`gui = true`
/// in `.turnout.toml`). Unlike [`app_env`] (which keeps the host `DBUS_SESSION_BUS_ADDRESS` and
/// `XDG_RUNTIME_DIR` so coding agents can reach host keyrings), a GUI app gets the screen's own
/// `XDG_RUNTIME_DIR`, relative `WAYLAND_DISPLAY`, private `DBUS_SESSION_BUS_ADDRESS`, Xwayland
/// `DISPLAY`, and software-rendering hints so Electron, Tauri/WebKitGTK, GTK, Qt, browsers, and
/// SDL apps all open cleanly inside the isolated Sway screen.
pub fn gui_app_env(p: &Paths, display: Option<&str>) -> Vec<(String, String)> {
    let mut env = app_env(p);
    if let Some((_, v)) = env.iter_mut().find(|(k, _)| k == "WAYLAND_DISPLAY") {
        *v = "wayland-1".to_owned();
    }
    env.push(("XDG_RUNTIME_DIR".into(), p.rt.display().to_string()));
    env.push(("XDG_SESSION_TYPE".into(), "wayland".into()));
    env.push(("DBUS_SESSION_BUS_ADDRESS".into(), p.bus_address()));
    env.push(("SDL_VIDEODRIVER".into(), "wayland,x11".into()));
    env.push(("WEBKIT_DISABLE_DMABUF_RENDERER".into(), "1".into()));
    if let Some(d) = display {
        env.push(("DISPLAY".into(), d.to_owned()));
    }
    env
}

/// sway's configuration: one headless output of `width`×`height` at `scale`, windows floating
/// and centred with clean ink-on-paper titlebars, a lightweight top status bar (`swaybar`), no
/// wallpaper program, and **no key bindings**: every key the agent or user sends reaches the app.
pub fn sway_config(
    width: u32,
    height: u32,
    scale: u32,
    xwayland: bool,
    display_file: &Path,
    bar_status_file: &Path,
    swaybar: Option<&Path>,
) -> String {
    let (w, h) = (width / scale.max(1), height / scale.max(1));
    let bar_path = bar_status_file.display().to_string().replace('\'', "'\\''");
    let swaybar_line = swaybar
        .map(|p| {
            let escaped = p.display().to_string().replace('\'', "'\\''");
            format!("    swaybar_command '{escaped}'\n")
        })
        .unwrap_or_default();
    format!(
        "output HEADLESS-1 mode {width}x{height} scale {scale} bg #eceae5 solid_color\n\
         swaybg_command -\n\
         swaynag_command -\n\
         font pango:monospace 10\n\
         default_border normal 2\n\
         default_floating_border normal 2\n\
         titlebar_border_thickness 1\n\
         titlebar_padding 6 3\n\
         client.focused          #1c1b18 #252420 #f5f4f0 #252420 #1c1b18\n\
         client.focused_inactive #b8b5ae #e5e3dd #4a4843 #b8b5ae #b8b5ae\n\
         client.unfocused        #c8c5be #eeece7 #615f59 #c8c5be #c8c5be\n\
         client.urgent           #a83226 #a83226 #f5f4f0 #a83226 #a83226\n\
         focus_follows_mouse no\n\
         focus_on_window_activation focus\n\
         floating_maximum_size {w} x {h}\n\
         xwayland {}\n\
         for_window [app_id=\".*\"] floating enable, move position center, title_format \"%title — %app_id\"\n\
         for_window [class=\".*\"] floating enable, move position center, title_format \"%title — %class\"\n\
         bar {{\n\
             position top\n\
             height 24\n\
             font pango:monospace 10\n\
         {swaybar_line}\
             status_command sh -c 'while :; do s=$(cat \"{bar_path}\" 2>/dev/null || printf \"Turnout\"); printf \"%s  |  %s\\n\" \"$s\" \"$(date +%H:%M)\" || exit 0; sleep 2; done'\n\
             colors {{\n\
                 background #f4f2ed\n\
                 statusline #252420\n\
                 separator  #b8b5ae\n\
                 focused_workspace  #252420 #252420 #f5f4f0\n\
                 active_workspace   #c8c5be #e5e3dd #252420\n\
                 inactive_workspace #f4f2ed #f4f2ed #615f59\n\
                 urgent_workspace   #a83226 #a83226 #f5f4f0\n\
             }}\n\
         }}\n\
         exec printf %s \"$DISPLAY\" > '{}'\n",
        if xwayland { "enable" } else { "disable" },
        display_file.display(),
    )
}

/// A session bus that knows no services of the user's (a plain `dbus-run-session` would start
/// the user's own portal and permission store in it), listening on `bus`.
pub fn bus_config(bus: &Path) -> String {
    format!(
        r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path={}</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#,
        bus.display()
    )
}

/// Wait until `path` exists, up to `limit`. `alive` is asked in between: a program that died
/// won't make it.
pub async fn appears(path: &Path, limit: Duration, mut alive: impl FnMut() -> bool) -> bool {
    let until = tokio::time::Instant::now() + limit;
    loop {
        if path.exists() {
            return true;
        }
        if !alive() || tokio::time::Instant::now() >= until {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sway_has_titlebars_top_bar_no_bindings_and_floats_windows() {
        let c = sway_config(
            1280,
            800,
            1,
            true,
            Path::new("/rt/display"),
            Path::new("/rt/bar_status"),
            Some(Path::new("/tools/bin/swaybar")),
        );
        assert!(c.contains("output HEADLESS-1 mode 1280x800 scale 1"));
        assert!(!c.contains("bindsym") && !c.contains("bindcode"));
        assert!(c.contains("default_border normal 2"));
        assert!(c.contains("default_floating_border normal 2"));
        assert!(c.contains("client.focused"));
        assert!(c.contains("title_format \"%title — %app_id\""));
        assert!(c.contains("title_format \"%title — %class\""));
        assert!(c.contains("bar {"));
        assert!(c.contains("position top"));
        assert!(c.contains("swaybar_command '/tools/bin/swaybar'"));
        assert!(c.contains("/rt/bar_status"));
        assert!(c.contains("floating enable"));
        assert!(c.contains("xwayland enable"));
        assert!(c.contains("floating_maximum_size 1280 x 800"));
        assert!(c.contains("> '/rt/display'"));
        let hidpi = sway_config(2560, 1600, 2, false, Path::new("/d"), Path::new("/b"), None);
        assert!(hidpi.contains("floating_maximum_size 1280 x 800"));
        assert!(hidpi.contains("xwayland disable"));
        assert!(!hidpi.contains("swaybar_command"));
    }

    #[test]
    fn bar_status_summarizes_size_windows_and_focus() {
        use turnout_protocol::desktop::{DesktopMode, DesktopState, DesktopWindow};
        let empty = DesktopState {
            mode: DesktopMode::Isolated,
            width: 1280,
            height: 800,
            scale: 1,
            windows: vec![],
            taken_over: false,
        };
        assert_eq!(
            format_bar_status(&empty),
            "Turnout  |  1280x800  |  0 windows"
        );
        let active = DesktopState {
            mode: DesktopMode::Isolated,
            width: 2560,
            height: 1600,
            scale: 2,
            windows: vec![DesktopWindow {
                id: 1,
                app: "yad".into(),
                title: "Turnout test".into(),
                focused: true,
            }],
            taken_over: true,
        };
        assert_eq!(
            format_bar_status(&active),
            "Turnout  |  2560x1600 (2x)  |  1 window  |  Taken over  |  Turnout test (yad)"
        );
    }

    #[test]
    fn the_bus_has_no_service_dirs() {
        let c = bus_config(Path::new("/rt/bus"));
        assert!(c.contains("<listen>unix:path=/rt/bus</listen>"));
        assert!(!c.contains("servicedir"));
    }

    #[test]
    fn apps_go_to_the_screen() {
        let p = Paths {
            rt: "/rt".into(),
            home: "/h".into(),
        };
        let env = app_env(&p);
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("WAYLAND_DISPLAY"), Some("/rt/wayland-1"));
        assert_eq!(get("AT_SPI_BUS_ADDRESS"), Some("unix:path=/rt/bus"));
        assert_eq!(get("DBUS_SESSION_BUS_ADDRESS"), None);
        assert_eq!(get("GSK_RENDERER"), Some("cairo"));
        assert_eq!(get("DISPLAY"), None);

        let gui = gui_app_env(&p, Some(":3"));
        let g = |k: &str| gui.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(g("WAYLAND_DISPLAY"), Some("wayland-1"));
        assert_eq!(g("XDG_RUNTIME_DIR"), Some("/rt"));
        assert_eq!(g("XDG_SESSION_TYPE"), Some("wayland"));
        assert_eq!(g("DBUS_SESSION_BUS_ADDRESS"), Some("unix:path=/rt/bus"));
        assert_eq!(g("AT_SPI_BUS_ADDRESS"), Some("unix:path=/rt/bus"));
        assert_eq!(g("DISPLAY"), Some(":3"));
        assert_eq!(g("WEBKIT_DISABLE_DMABUF_RENDERER"), Some("1"));
        assert_eq!(g("SDL_VIDEODRIVER"), Some("wayland,x11"));
    }

    #[test]
    fn finds_programs_and_says_what_is_missing() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let bin = d.path().join("bin");
        let libexec = d.path().join("libexec");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&libexec).unwrap();
        let make = |p: PathBuf| {
            std::fs::write(&p, "").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        make(bin.join("sway"));
        let err = find(None, Some(bin.as_os_str())).unwrap_err();
        assert_eq!(err, "wayvnc, dbus-daemon");
        make(bin.join("wayvnc"));
        make(bin.join("dbus-daemon"));
        make(libexec.join("at-spi2-registryd"));
        let p = find(Some(d.path()), None).unwrap();
        assert_eq!(p.sway, bin.join("sway"));
        assert_eq!(p.registryd, Some(libexec.join("at-spi2-registryd")));
        assert_eq!(p.xwayland, None);
    }
}
