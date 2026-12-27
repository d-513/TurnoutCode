//! `turnoutd` as a background service of the user: a systemd **user** unit on Linux, a LaunchAgent
//! on macOS. Written by `turnoutd join`, removed by `turnoutd leave` (`join.rs`).
//!
//! The service runs `turnoutd run`. Everything it needs to find its Hub is in `node.toml` and
//! `node.key` (see `join.rs`), so the unit carries only what a service doesn't get from the user's
//! session: the program, the user's `PATH` (so the agent CLIs are found) and, for a dev setup,
//! where its folders are.
//!
//! A unit this module didn't write (the NixOS or home-manager module, a package, by hand) is never
//! touched: [`Service::registration`] says [`Registration::Elsewhere`] and the caller only writes
//! settings. This is the service the desktop app's `external` mode attaches to (`attach.rs`).

use std::path::{Path, PathBuf};

/// The systemd unit's name.
pub const UNIT: &str = "turnoutd.service";
/// The LaunchAgent's label and file stem (the desktop app's login item is `dev.turnout.code`).
pub const LABEL: &str = "dev.turnout.node";

/// Marks the files this module wrote: those are ours to change and remove.
const MARK: &str = "Written by `turnoutd join`; `turnoutd leave` removes it.";

/// Environment of the joining shell that the service gets too. `TURNOUT_LSP_PATH` is set by the Nix
/// package's wrapper, which the service doesn't run (it runs the program behind it, [`stable_path`]).
const PASSED: &[&str] = &["XDG_CONFIG_HOME", "XDG_STATE_HOME", "TURNOUT_LSP_PATH"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Systemd,
    Launchd,
}

impl Kind {
    /// The service manager of this computer, if there is one we know.
    pub fn here() -> Option<Self> {
        if cfg!(target_os = "macos") {
            Some(Self::Launchd)
        } else if cfg!(target_os = "linux") && Path::new("/run/systemd/system").is_dir() {
            Some(Self::Systemd)
        } else {
            None
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Systemd => "systemd user unit",
            Self::Launchd => "LaunchAgent",
        }
    }
}

/// What the service runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spec {
    /// The program (`turnoutd`), see [`stable_path`].
    pub exe: PathBuf,
    /// Environment the service gets: `PATH`, folders of a dev setup.
    pub env: Vec<(String, String)>,
    /// Where a service without a journal writes its output (LaunchAgent).
    pub log: PathBuf,
}

impl Spec {
    /// This program, with the environment of this process that the service needs. `cfg` says where
    /// the folders are when they are not the XDG ones (`TURNOUT_HOME`, dev and sandboxes).
    pub fn here(cfg: &crate::config::DaemonConfig) -> Self {
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("turnoutd"));
        let mut env = Vec::new();
        if let Some(path) = std::env::var_os("PATH").and_then(|p| p.into_string().ok()) {
            env.push(("PATH".to_owned(), path));
        }
        if let Some(home) = &cfg.home {
            env.push(("TURNOUT_HOME".to_owned(), home.display().to_string()));
        }
        if let Some(dir) = &cfg.runtime_dir {
            env.push(("TURNOUT_RUNTIME_DIR".to_owned(), dir.display().to_string()));
        }
        if let Some(file) = &cfg.node_config {
            env.push(("TURNOUT_NODE_CONFIG".to_owned(), file.display().to_string()));
        }
        for key in PASSED {
            if let Some(v) = std::env::var_os(key).and_then(|v| v.into_string().ok())
                && Path::new(&v).is_absolute()
            {
                env.push(((*key).to_owned(), v));
            }
        }
        Self {
            exe: stable_path(&exe),
            env,
            log: cfg.state_dir().join("turnoutd.log"),
        }
    }
}

/// Versioned package stores whose direct paths break across updates.
fn is_ephemeral_store(path: &Path) -> bool {
    path.starts_with("/nix/store")
        || path.starts_with("/opt/homebrew/Caskroom")
        || path.starts_with("/usr/local/Caskroom")
}

/// The path that starts `exe` and keeps working after an update. From the Nix store or a Homebrew
/// Caskroom, the same program on `PATH` that links to it (a profile or Homebrew bin link, where
/// the versioned store path changes with every build).
pub fn stable_path(exe: &Path) -> PathBuf {
    if !is_ephemeral_store(exe) {
        return exe.to_owned();
    }
    let real = std::fs::canonicalize(exe).unwrap_or_else(|_| exe.to_owned());
    let name = exe.file_name().map(|n| n.to_owned()).unwrap_or_default();
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .map(|d| d.join(&name))
        .find(|c| !is_ephemeral_store(c) && std::fs::canonicalize(c).is_ok_and(|r| r == real))
        .unwrap_or_else(|| exe.to_owned())
}

// ---------------------------------------------------------------------------------------
// The files (pure)
// ---------------------------------------------------------------------------------------

/// A value inside double quotes for a systemd unit: `%` is a specifier; `$` an expansion in
/// `ExecStart=` (`command`), not in `Environment=`.
fn systemd_quote(s: &str, command: bool) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '%' => out.push_str("%%"),
            '$' if command => out.push_str("$$"),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `~/.config/systemd/user/turnoutd.service`.
pub fn systemd_unit(spec: &Spec) -> String {
    let env: String = spec
        .env
        .iter()
        .map(|(k, v)| {
            format!(
                "Environment={}\n",
                systemd_quote(&format!("{k}={v}"), false)
            )
        })
        .collect();
    format!(
        "# {MARK}\n\
         [Unit]\n\
         Description=Turnout Code node\n\
         After=network-online.target\n\
         Wants=network-online.target\n\
         \n\
         [Service]\n\
         ExecStart={} run\n\
         {env}\
         Restart=on-failure\n\
         RestartSec=5\n\
         KillSignal=SIGTERM\n\
         TimeoutStopSec=20\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        systemd_quote(&spec.exe.display().to_string(), true)
    )
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// `~/Library/LaunchAgents/dev.turnout.node.plist`.
pub fn launchd_plist(spec: &Spec) -> String {
    let env: String = spec
        .env
        .iter()
        .map(|(k, v)| format!("    <key>{}</key><string>{}</string>\n", xml(k), xml(v)))
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<!-- {MARK} -->
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array><string>{}</string><string>run</string></array>
  <key>EnvironmentVariables</key>
  <dict>
{env}  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ThrottleInterval</key><integer>5</integer>
  <key>StandardOutPath</key><string>{log}</string>
  <key>StandardErrorPath</key><string>{log}</string>
</dict>
</plist>
"#,
        xml(&spec.exe.display().to_string()),
        log = xml(&spec.log.display().to_string()),
    )
}

// ---------------------------------------------------------------------------------------
// Talking to systemctl / launchctl
// ---------------------------------------------------------------------------------------

/// What `systemctl` or `launchctl` answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CtlOutput {
    pub ok: bool,
    /// stdout and stderr, trimmed.
    pub text: String,
}

/// Runs `systemctl` / `launchctl`. The real one is [`System`]; tests record the calls.
pub trait Ctl {
    fn run(&self, program: &str, args: &[&str]) -> std::io::Result<CtlOutput>;
}

pub struct System;

impl Ctl for System {
    fn run(&self, program: &str, args: &[&str]) -> std::io::Result<CtlOutput> {
        let out = std::process::Command::new(program).args(args).output()?;
        let mut text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        let err = String::from_utf8_lossy(&out.stderr);
        if !err.trim().is_empty() {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(err.trim());
        }
        Ok(CtlOutput {
            ok: out.status.success(),
            text,
        })
    }
}

/// Who owns the registration of this computer's service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Registration {
    /// None.
    None,
    /// Written by `turnoutd join`.
    Ours,
    /// Set up by something else (a NixOS or home-manager module, a package, by hand): at this path.
    Elsewhere(PathBuf),
}

/// What [`Service::install`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Installed {
    /// Written, enabled, started (or restarted).
    Registered { path: PathBuf },
    /// Someone else's: nothing written.
    Elsewhere { path: PathBuf },
}

/// This computer's service manager and the files it reads.
pub struct Service<'a> {
    kind: Kind,
    /// The unit or plist this module writes.
    path: PathBuf,
    /// Other places a unit of that name would be found (system and package directories).
    others: Vec<PathBuf>,
    ctl: &'a dyn Ctl,
    spec: Spec,
    uid: u32,
}

impl<'a> Service<'a> {
    /// The service manager here. `Err` says what to do instead.
    pub fn here(ctl: &'a dyn Ctl, spec: Spec) -> anyhow::Result<Self> {
        let Some(kind) = Kind::here() else {
            anyhow::bail!(
                "this computer has no service manager turnoutd knows (systemd or launchd). Run \
                 `turnoutd run` yourself (a terminal multiplexer, rc.local, your init system), or \
                 join with `--no-service` and start it your way"
            );
        };
        let home = std::env::home_dir()
            .filter(|p| p.is_absolute())
            .ok_or_else(|| anyhow::anyhow!("cannot tell the home folder ($HOME is not set)"))?;
        let (path, others) = match kind {
            Kind::Launchd => (
                home.join("Library/LaunchAgents")
                    .join(format!("{LABEL}.plist")),
                vec![],
            ),
            Kind::Systemd => {
                let config = std::env::var_os("XDG_CONFIG_HOME")
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute())
                    .unwrap_or_else(|| home.join(".config"));
                let mut others = vec![
                    PathBuf::from("/etc/systemd/user").join(UNIT),
                    PathBuf::from("/run/systemd/user").join(UNIT),
                    PathBuf::from("/usr/lib/systemd/user").join(UNIT),
                    PathBuf::from("/usr/local/lib/systemd/user").join(UNIT),
                ];
                others.extend(
                    std::env::var("XDG_CONFIG_DIRS")
                        .unwrap_or_default()
                        .split(':')
                        .filter(|d| Path::new(d).is_absolute())
                        .map(|d| Path::new(d).join("systemd/user").join(UNIT)),
                );
                (config.join("systemd/user").join(UNIT), others)
            }
        };
        Ok(Self::at(kind, path, others, ctl, spec))
    }

    /// With the files at chosen places (tests).
    pub fn at(
        kind: Kind,
        path: PathBuf,
        others: Vec<PathBuf>,
        ctl: &'a dyn Ctl,
        spec: Spec,
    ) -> Self {
        Self {
            kind,
            path,
            others,
            ctl,
            spec,
            // SAFETY: no preconditions.
            uid: unsafe { libc::getuid() },
        }
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// The file `join` writes.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Where the service's output goes, as a command to run or a file.
    pub fn logs(&self) -> String {
        match self.kind {
            Kind::Systemd => "journalctl --user -u turnoutd -f".to_owned(),
            Kind::Launchd => format!("tail -f {}", self.spec.log.display()),
        }
    }

    /// Who set up the service that exists, if any.
    pub fn registration(&self) -> Registration {
        // A link is a module's (home-manager, NixOS): ours are plain files.
        match std::fs::symlink_metadata(&self.path) {
            Ok(m) if m.file_type().is_symlink() => {
                return Registration::Elsewhere(self.path.clone());
            }
            Ok(_) => {
                return match std::fs::read_to_string(&self.path) {
                    Ok(body) if body.contains(MARK) => Registration::Ours,
                    _ => Registration::Elsewhere(self.path.clone()),
                };
            }
            Err(_) => {}
        }
        match self.others.iter().find(|p| p.exists()) {
            Some(p) => Registration::Elsewhere(p.clone()),
            None => Registration::None,
        }
    }

    fn ctl(&self, args: &[&str]) -> anyhow::Result<CtlOutput> {
        let program = match self.kind {
            Kind::Systemd => "systemctl",
            Kind::Launchd => "launchctl",
        };
        let shown = || format!("{program} {}", args.join(" "));
        self.ctl.run(program, args).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                anyhow::anyhow!(
                    "`{program}` is not on PATH. The service file is written ({}); start it once \
                     `{program}` works, or run `turnoutd run` yourself",
                    self.path.display()
                )
            } else {
                anyhow::anyhow!("cannot run `{}`: {e}", shown())
            }
        })
    }

    fn ctl_ok(&self, args: &[&str]) -> anyhow::Result<()> {
        let out = self.ctl(args)?;
        if out.ok {
            return Ok(());
        }
        let program = match self.kind {
            Kind::Systemd => "systemctl",
            Kind::Launchd => "launchctl",
        };
        anyhow::bail!(
            "`{program} {}` failed: {}\nThe service file is written ({}). {}",
            args.join(" "),
            out.text,
            self.path.display(),
            match self.kind {
                Kind::Systemd =>
                    "It needs your user's systemd session (log in at the computer or enable \
                     lingering: `loginctl enable-linger $USER`); until then run `turnoutd run`",
                Kind::Launchd => "Run `turnoutd run` meanwhile",
            }
        )
    }

    fn domain(&self) -> String {
        format!("gui/{}", self.uid)
    }

    /// Write the service file, enable it and start it (restart it if it runs: new settings).
    /// Someone else's service is left alone.
    pub fn install(&self) -> anyhow::Result<Installed> {
        if let Registration::Elsewhere(path) = self.registration() {
            return Ok(Installed::Elsewhere { path });
        }
        let body = match self.kind {
            Kind::Systemd => systemd_unit(&self.spec),
            Kind::Launchd => launchd_plist(&self.spec),
        };
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| anyhow::anyhow!("cannot create {}: {e}", dir.display()))?;
        }
        if self.kind == Kind::Launchd
            && let Some(dir) = self.spec.log.parent()
        {
            std::fs::create_dir_all(dir)
                .map_err(|e| anyhow::anyhow!("cannot create {}: {e}", dir.display()))?;
        }
        std::fs::write(&self.path, body)
            .map_err(|e| anyhow::anyhow!("cannot write {}: {e}", self.path.display()))?;
        match self.kind {
            Kind::Systemd => {
                self.ctl_ok(&["--user", "daemon-reload"])?;
                self.ctl_ok(&["--user", "enable", UNIT])?;
                self.ctl_ok(&["--user", "restart", UNIT])?;
            }
            Kind::Launchd => {
                let target = format!("{}/{LABEL}", self.domain());
                // Not loaded yet is fine.
                let _ = self.ctl(&["bootout", &target]);
                self.ctl_ok(&[
                    "bootstrap",
                    &self.domain(),
                    &self.path.display().to_string(),
                ])?;
            }
        }
        Ok(Installed::Registered {
            path: self.path.clone(),
        })
    }

    /// Stop the service and remove its file. `Ok(false)`: there was none of ours.
    pub fn remove(&self) -> anyhow::Result<bool> {
        if self.registration() != Registration::Ours {
            return Ok(false);
        }
        match self.kind {
            Kind::Systemd => {
                // Stopped or not loaded: the file goes either way.
                let _ = self.ctl(&["--user", "disable", "--now", UNIT]);
            }
            Kind::Launchd => {
                let _ = self.ctl(&["bootout", &format!("{}/{LABEL}", self.domain())]);
            }
        }
        std::fs::remove_file(&self.path)
            .map_err(|e| anyhow::anyhow!("cannot remove {}: {e}", self.path.display()))?;
        if self.kind == Kind::Systemd {
            let _ = self.ctl(&["--user", "daemon-reload"]);
        }
        Ok(true)
    }

    /// Does the service manager say it runs? `None` when it can't be asked.
    pub fn running(&self) -> Option<bool> {
        let out = match self.kind {
            Kind::Systemd => self.ctl(&["--user", "is-active", UNIT]).ok()?,
            Kind::Launchd => self
                .ctl(&["print", &format!("{}/{LABEL}", self.domain())])
                .ok()?,
        };
        Some(match self.kind {
            Kind::Systemd => out.ok && out.text.lines().next() == Some("active"),
            Kind::Launchd => out.ok && out.text.contains("state = running"),
        })
    }
}

/// Is lingering on for this user (the user's systemd keeps running after the last logout)?
/// `None` where it can't be told.
pub fn lingering() -> Option<bool> {
    if Kind::here()? != Kind::Systemd {
        return None;
    }
    let user = std::env::var("USER").ok().filter(|u| !u.is_empty())?;
    Some(Path::new("/var/lib/systemd/linger").join(user).exists())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Records the calls; `fail` makes the ones containing it fail.
    #[derive(Default)]
    pub struct Fake {
        pub calls: RefCell<Vec<String>>,
        pub fail: Option<&'static str>,
        pub active: bool,
    }

    impl Ctl for Fake {
        fn run(&self, program: &str, args: &[&str]) -> std::io::Result<CtlOutput> {
            let line = format!("{program} {}", args.join(" "));
            self.calls.borrow_mut().push(line.clone());
            let ok = self.fail.is_none_or(|f| !line.contains(f));
            let text = match (ok, args.contains(&"is-active")) {
                (false, _) => "Failed to connect to bus".to_owned(),
                (true, true) => if self.active { "active" } else { "inactive" }.to_owned(),
                _ => String::new(),
            };
            Ok(CtlOutput {
                ok: ok && (!args.contains(&"is-active") || self.active),
                text,
            })
        }
    }

    fn spec() -> Spec {
        Spec {
            exe: "/opt/t u/turnoutd".into(),
            env: vec![
                ("PATH".into(), "/a/bin:/b/100%/bin".into()),
                ("TURNOUT_HOME".into(), "/h".into()),
            ],
            log: "/s/turnoutd.log".into(),
        }
    }

    pub fn service<'a>(dir: &Path, ctl: &'a Fake) -> Service<'a> {
        Service::at(
            Kind::Systemd,
            dir.join("user").join(UNIT),
            vec![dir.join("etc").join(UNIT)],
            ctl,
            spec(),
        )
    }

    #[test]
    fn the_unit_runs_this_program_with_the_users_path() {
        let unit = systemd_unit(&spec());
        assert!(unit.starts_with("# Written by `turnoutd join`"), "{unit}");
        assert!(
            unit.contains("ExecStart=\"/opt/t u/turnoutd\" run\n"),
            "{unit}"
        );
        assert!(
            unit.contains("Environment=\"PATH=/a/bin:/b/100%%/bin\"\n"),
            "{unit}"
        );
        assert!(unit.contains("Environment=\"TURNOUT_HOME=/h\"\n"), "{unit}");
        assert!(unit.contains("WantedBy=default.target"), "{unit}");
        assert!(unit.contains("Restart=on-failure"), "{unit}");
    }

    #[test]
    fn systemd_quoting() {
        assert_eq!(systemd_quote("a b", true), "\"a b\"");
        assert_eq!(systemd_quote("a\"b\\c", true), "\"a\\\"b\\\\c\"");
        assert_eq!(systemd_quote("100%$x", true), "\"100%%$$x\"");
        assert_eq!(systemd_quote("100%$x", false), "\"100%%$x\"");
        // `Environment=` keeps a `$` as it is.
        let unit = systemd_unit(&Spec {
            env: vec![("PATH".into(), "/a$b".into())],
            ..spec()
        });
        assert!(unit.contains("Environment=\"PATH=/a$b\"\n"), "{unit}");
    }

    #[test]
    fn the_plist_runs_this_program_and_escapes_xml() {
        let plist = launchd_plist(&Spec {
            env: vec![("PATH".into(), "/a&b:/c".into())],
            ..spec()
        });
        assert!(plist.contains("<key>Label</key><string>dev.turnout.node</string>"));
        assert!(
            plist.contains("<array><string>/opt/t u/turnoutd</string><string>run</string></array>")
        );
        assert!(plist.contains("<key>PATH</key><string>/a&amp;b:/c</string>"));
        assert!(plist.contains("<key>KeepAlive</key><true/>"));
        assert!(plist.contains("<string>/s/turnoutd.log</string>"));
        assert!(plist.contains(MARK));
    }

    #[test]
    fn a_nix_store_path_becomes_the_profile_link() {
        assert_eq!(
            stable_path(Path::new("/usr/bin/turnoutd")),
            PathBuf::from("/usr/bin/turnoutd")
        );
        // Not in the store as far as PATH knows: itself.
        assert_eq!(
            stable_path(Path::new("/nix/store/zzz-not-there/bin/turnoutd")),
            PathBuf::from("/nix/store/zzz-not-there/bin/turnoutd")
        );
        assert!(is_ephemeral_store(Path::new(
            "/nix/store/abc-turnout/bin/turnoutd"
        )));
        assert!(is_ephemeral_store(Path::new(
            "/opt/homebrew/Caskroom/turnout-code/0.1.0/Turnout Code.app/Contents/MacOS/turnoutd"
        )));
        assert!(!is_ephemeral_store(Path::new(
            "/Applications/Turnout Code.app/Contents/MacOS/turnoutd"
        )));
    }

    #[test]
    fn install_writes_enables_and_restarts_and_remove_undoes_it() {
        let dir = tempfile::tempdir().unwrap();
        let ctl = Fake::default();
        let svc = service(dir.path(), &ctl);
        assert_eq!(svc.registration(), Registration::None);
        assert!(!svc.remove().unwrap());

        let Installed::Registered { path } = svc.install().unwrap() else {
            panic!()
        };
        assert_eq!(path, dir.path().join("user").join(UNIT));
        assert_eq!(svc.registration(), Registration::Ours);
        assert_eq!(
            *ctl.calls.borrow(),
            [
                "systemctl --user daemon-reload",
                "systemctl --user enable turnoutd.service",
                "systemctl --user restart turnoutd.service",
            ]
        );
        // Again: rewritten and restarted (new settings), not an error.
        svc.install().unwrap();

        ctl.calls.borrow_mut().clear();
        assert!(svc.remove().unwrap());
        assert!(!path.exists());
        assert_eq!(svc.registration(), Registration::None);
        assert_eq!(
            ctl.calls.borrow()[0],
            "systemctl --user disable --now turnoutd.service"
        );
    }

    #[test]
    fn a_unit_from_a_module_or_a_package_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let ctl = Fake::default();
        let svc = service(dir.path(), &ctl);

        // A link (home-manager).
        std::fs::create_dir_all(dir.path().join("user")).unwrap();
        std::fs::write(dir.path().join("target"), "[Service]\n").unwrap();
        std::os::unix::fs::symlink(dir.path().join("target"), svc.path()).unwrap();
        assert!(matches!(svc.registration(), Registration::Elsewhere(_)));
        assert!(matches!(
            svc.install().unwrap(),
            Installed::Elsewhere { .. }
        ));
        assert!(!svc.remove().unwrap());
        assert!(ctl.calls.borrow().is_empty());
        std::fs::remove_file(svc.path()).unwrap();

        // A plain file that isn't ours.
        std::fs::write(svc.path(), "[Service]\nExecStart=/x\n").unwrap();
        assert!(matches!(svc.registration(), Registration::Elsewhere(_)));
        std::fs::remove_file(svc.path()).unwrap();

        // In a system directory (the NixOS module).
        std::fs::create_dir_all(dir.path().join("etc")).unwrap();
        std::fs::write(dir.path().join("etc").join(UNIT), "[Service]\n").unwrap();
        assert_eq!(
            svc.registration(),
            Registration::Elsewhere(dir.path().join("etc").join(UNIT))
        );
        assert!(matches!(
            svc.install().unwrap(),
            Installed::Elsewhere { .. }
        ));
        assert!(!svc.path().exists());
    }

    #[test]
    fn a_systemctl_failure_says_what_to_do_and_keeps_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let ctl = Fake {
            fail: Some("enable"),
            ..Default::default()
        };
        let svc = service(dir.path(), &ctl);
        let err = svc.install().unwrap_err().to_string();
        assert!(
            err.contains("systemctl --user enable turnoutd.service"),
            "{err}"
        );
        assert!(err.contains("Failed to connect to bus"), "{err}");
        assert!(err.contains("turnoutd run"), "{err}");
        assert!(svc.path().exists());
    }

    #[test]
    fn running_asks_the_service_manager() {
        let dir = tempfile::tempdir().unwrap();
        let on = Fake {
            active: true,
            ..Default::default()
        };
        assert_eq!(service(dir.path(), &on).running(), Some(true));
        let off = Fake::default();
        assert_eq!(service(dir.path(), &off).running(), Some(false));
    }
}
