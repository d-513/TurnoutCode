//! The programs of a chat's screen: finding them, their configuration, and starting them.
//!
//! One screen = a D-Bus session bus of its own (also its accessibility bus), sway headless on
//! pixman, `at-spi2-registryd` on that bus, and wayvnc on a unix socket while somebody watches.
//! All of them run in one process group with a private `XDG_RUNTIME_DIR` and `HOME`.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// Programs needed for a screen; `xwayland` and `registryd` make it better but aren't needed.
#[derive(Clone, Debug, PartialEq)]
pub struct Programs {
    pub sway: PathBuf,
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
    Ok(Programs {
        sway,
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
    pub fn bus_address(&self) -> String {
        format!("unix:path={}", self.bus().display())
    }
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

/// sway's configuration: one headless output of `width`×`height` at `scale`, windows floating
/// and centred at the size they ask for (as on a normal desktop), no bar, no background program
/// and **no key bindings**: every key the agent or the user sends reaches the app.
pub fn sway_config(
    width: u32,
    height: u32,
    scale: u32,
    xwayland: bool,
    display_file: &Path,
) -> String {
    let (w, h) = (width / scale.max(1), height / scale.max(1));
    format!(
        "output HEADLESS-1 mode {width}x{height} scale {scale} bg #e6e6e6 solid_color\n\
         swaybg_command -\n\
         swaynag_command -\n\
         default_border none\n\
         default_floating_border none\n\
         focus_follows_mouse no\n\
         focus_on_window_activation focus\n\
         floating_maximum_size {w} x {h}\n\
         xwayland {}\n\
         for_window [app_id=\".*\"] floating enable, move position center\n\
         for_window [class=\".*\"] floating enable, move position center\n\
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
    fn sway_has_no_bindings_and_floats_windows() {
        let c = sway_config(1280, 800, 1, true, Path::new("/rt/display"));
        assert!(c.contains("output HEADLESS-1 mode 1280x800 scale 1"));
        assert!(!c.contains("bindsym") && !c.contains("bindcode"));
        assert!(c.contains("floating enable"));
        assert!(c.contains("xwayland enable"));
        assert!(c.contains("floating_maximum_size 1280 x 800"));
        assert!(c.contains("> '/rt/display'"));
        let hidpi = sway_config(2560, 1600, 2, false, Path::new("/d"));
        assert!(hidpi.contains("floating_maximum_size 1280 x 800"));
        assert!(hidpi.contains("xwayland disable"));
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
