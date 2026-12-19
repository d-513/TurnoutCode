//! Start the app at login: a login item the app writes itself, so it can say whether one exists
//! and keep its path current.
//!
//! * Linux: `$XDG_CONFIG_HOME/autostart/dev.turnout.code.desktop` (XDG autostart; GNOME, KDE, …).
//! * macOS: `~/Library/LaunchAgents/dev.turnout.code.plist` (`RunAtLoad`).
//!
//! The item runs the app with `--autostart` (see `start_hidden`). One the app didn't write (a Nix
//! or home-manager module, say) counts as on and is left alone. The app rewrites its own item at
//! every start, so it follows the app when its path changes (a Nix store path after an update).

use std::path::{Path, PathBuf};

/// Marks the items this app wrote.
const MARK: &str = "X-Turnout-Written-By=app";
const LABEL: &str = "dev.turnout.code";

pub struct Status {
    pub enabled: bool,
    /// Why it can't be changed from the app, if so.
    pub note: Option<String>,
}

/// Where the login item goes; `None` where the app has none.
fn item_path() -> Option<PathBuf> {
    let home = std::env::home_dir()?;
    if cfg!(target_os = "macos") {
        return Some(
            home.join("Library/LaunchAgents")
                .join(format!("{LABEL}.plist")),
        );
    }
    if cfg!(target_os = "linux") {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".config"));
        return Some(config.join("autostart").join(format!("{LABEL}.desktop")));
    }
    None
}

pub fn status() -> Status {
    let Some(path) = item_path() else {
        return Status {
            enabled: false,
            note: Some("Not available on this system.".into()),
        };
    };
    status_at(&path)
}

fn status_at(path: &Path) -> Status {
    match std::fs::read_to_string(path) {
        Ok(body) if body.contains(MARK) => Status {
            enabled: !body.contains("Hidden=true"),
            note: None,
        },
        Ok(body) => Status {
            enabled: !body.contains("Hidden=true"),
            note: Some(format!(
                "Set up outside the app ({}); change it there.",
                path.display()
            )),
        },
        Err(_) => Status {
            enabled: false,
            note: None,
        },
    }
}

pub fn set(on: bool) -> Result<(), String> {
    let path = item_path().ok_or("Starting at login is not available on this system.")?;
    set_at(&path, on, &launcher())
}

fn set_at(path: &Path, on: bool, exe: &Path) -> Result<(), String> {
    if let Some(note) = status_at(path).note {
        return Err(note);
    }
    if on {
        write_item(path, exe)
    } else {
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("cannot remove {}: {e}", path.display())),
        }
    }
}

/// At app start: point the app's own item at this app.
pub fn refresh() {
    let Some(path) = item_path() else { return };
    let exe = launcher();
    if status_at(&path).note.is_none()
        && std::fs::read_to_string(&path).is_ok_and(|b| b != item(&exe))
        && let Err(e) = write_item(&path, &exe)
    {
        tracing::warn!(error = %e, "cannot update the login item");
    }
}

fn write_item(path: &Path, exe: &Path) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    std::fs::write(path, item(exe)).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn item(exe: &Path) -> String {
    if cfg!(target_os = "macos") {
        let esc = |s: &str| {
            s.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        };
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<!-- {MARK} -->
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array><string>{}</string><string>--autostart</string></array>
  <key>RunAtLoad</key><true/>
</dict>
</plist>
"#,
            esc(&exe.display().to_string())
        )
    } else {
        format!(
            "[Desktop Entry]\nType=Application\nName=Turnout Code\nComment=Runs this computer's Turnout node\nExec={} --autostart\nIcon=dev.turnout.code\nTerminal=false\nX-GNOME-Autostart-enabled=true\n{MARK}\n",
            exec_quote(&exe.display().to_string())
        )
    }
}

/// Quote an `Exec` argument as the Desktop Entry spec wants.
fn exec_quote(arg: &str) -> String {
    if !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c))
    {
        return arg.to_owned();
    }
    let mut out = String::from("\"");
    for c in arg.chars() {
        match c {
            '"' | '`' | '$' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The path that starts this app. From the Nix store, prefer the same program on `PATH`
/// (a profile link that survives updates, where the store path doesn't).
fn launcher() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("turnout-desktop"));
    if !exe.starts_with("/nix/store") {
        return exe;
    }
    let real = std::fs::canonicalize(&exe).unwrap_or_else(|_| exe.clone());
    let name = exe.file_name().map(|n| n.to_owned()).unwrap_or_default();
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .map(|d| d.join(&name))
        .find(|c| !c.starts_with("/nix/store") && std::fs::canonicalize(c).is_ok_and(|r| r == real))
        .unwrap_or(exe)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_quoting() {
        assert_eq!(
            exec_quote("/usr/bin/turnout-desktop"),
            "/usr/bin/turnout-desktop"
        );
        assert_eq!(exec_quote("/Apps/My App/t"), "\"/Apps/My App/t\"");
        assert_eq!(exec_quote("/a/$x\"%"), "\"/a/\\$x\\\"%%\"");
    }

    #[test]
    fn on_off_and_items_written_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("autostart/x.desktop");
        let exe = Path::new("/opt/turnout/turnout-desktop");
        assert!(!status_at(&path).enabled);
        set_at(&path, true, exe).unwrap();
        let s = status_at(&path);
        assert!(s.enabled && s.note.is_none());
        let body = std::fs::read_to_string(&path).unwrap();
        if cfg!(target_os = "linux") {
            assert!(
                body.contains("Exec=/opt/turnout/turnout-desktop --autostart"),
                "{body}"
            );
        }
        set_at(&path, false, exe).unwrap();
        assert!(!path.exists());
        set_at(&path, false, exe).unwrap();

        // Someone else's: on, and not ours to change.
        std::fs::write(&path, "[Desktop Entry]\nExec=turnout-desktop --autostart\n").unwrap();
        let s = status_at(&path);
        assert!(s.enabled && s.note.is_some());
        assert!(set_at(&path, false, exe).is_err());
        assert!(path.exists());
    }
}
