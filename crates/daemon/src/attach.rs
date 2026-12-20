//! Which `turnoutd` the desktop app uses (Smart Attach).
//!
//! [`look`] gathers what is there: does a daemon answer on `daemon.sock`, and who holds the state
//! dir's `daemon.lock` (the holder writes a [`LockInfo`] into it, so a daemon on another socket,
//! e.g. one started with a different `XDG_RUNTIME_DIR`, is still found). [`decide`] is the pure
//! rule; the desktop app runs it every few seconds (`crates/desktop/src/daemon.rs`), so it also
//! notices a daemon that started, stopped or restarted after it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::config::DaemonConfig;
use crate::ipc::{self, PingInfo};

/// How long a daemon that holds the state dir may take to answer before it counts as stuck.
pub const STARTUP_GRACE: Duration = Duration::from_secs(30);

/// What the app does about the node (`desktop.json` `node`, `TURNOUT_DESKTOP_NODE`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeMode {
    /// Use a running `turnoutd`, else run the node inside the app (also when that one stops).
    #[default]
    Auto,
    /// Only use a `turnoutd` that runs on its own (the service `turnoutd join` registers, a module, by
    /// hand); never run one in the app.
    External,
    /// Run no node from the app (viewer only). A `turnoutd` that runs anyway is still used.
    Off,
}

impl NodeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::External => "external",
            Self::Off => "off",
        }
    }
}

impl std::str::FromStr for NodeMode {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" | "" => Ok(Self::Auto),
            "external" => Ok(Self::External),
            "off" => Ok(Self::Off),
            other => Err(format!(
                "unknown node mode {other:?} (auto, external or off)"
            )),
        }
    }
}

/// Written into `<state_dir>/daemon.lock` by the daemon holding it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockInfo {
    pub pid: u32,
    pub socket: PathBuf,
    pub build: String,
}

/// The state dir's `daemon.lock`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lock {
    Free,
    /// Another process (or another part of this one) holds it; what it wrote, if readable.
    Held(Option<LockInfo>),
}

/// A daemon that answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub socket: PathBuf,
    pub ping: PingInfo,
}

/// What [`look`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub answer: Option<Answer>,
    pub lock: Lock,
    /// Where this app looks: its own socket and state dir.
    pub socket: PathBuf,
    pub state_dir: PathBuf,
}

/// What to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Use the daemon that answered. `warnings`: it was built from other sources, or keeps
    /// another state dir.
    Attach {
        socket: PathBuf,
        ping: PingInfo,
        warnings: Vec<String>,
    },
    /// A daemon holds the state dir and should answer soon (it is starting).
    Wait { holder: Option<LockInfo> },
    /// A daemon holds the state dir but has not answered for [`STARTUP_GRACE`].
    Stuck { problem: String },
    /// Nothing runs: start the daemon inside the app.
    RunInApp,
    /// Nothing runs and the app may not start one ([`NodeMode::External`]).
    Absent { problem: String },
    /// Nothing runs and none is wanted ([`NodeMode::Off`]).
    Off,
}

/// The rule. `waited` = how long the app has seen the state dir held without an answer.
pub fn decide(mode: NodeMode, seen: &Seen, waited: Duration) -> Plan {
    if let Some(a) = &seen.answer {
        let mut warnings = vec![];
        if a.ping.version != crate::BUILD {
            warnings.push(format!(
                "turnoutd was built from other sources ({}) than this app ({}). Restart it after updating both.",
                a.ping.version,
                crate::BUILD
            ));
        }
        if Path::new(&a.ping.state_dir) != seen.state_dir {
            warnings.push(format!(
                "turnoutd keeps its data in {}, this app expects {}.",
                a.ping.state_dir,
                seen.state_dir.display()
            ));
        }
        return Plan::Attach {
            socket: a.socket.clone(),
            ping: a.ping.clone(),
            warnings,
        };
    }
    match &seen.lock {
        Lock::Held(holder) if waited < STARTUP_GRACE => Plan::Wait {
            holder: holder.clone(),
        },
        Lock::Held(holder) => {
            let who = holder.as_ref().map_or("Another process".to_owned(), |h| {
                format!("turnoutd (pid {})", h.pid)
            });
            let socket = holder.as_ref().map_or(&seen.socket, |h| &h.socket);
            Plan::Stuck {
                problem: format!(
                    "{who} holds {} but doesn't answer on {}. Stop it, or wait for it to finish starting.",
                    seen.state_dir.display(),
                    socket.display()
                ),
            }
        }
        Lock::Free => match mode {
            NodeMode::Auto => Plan::RunInApp,
            NodeMode::External => Plan::Absent {
                problem: format!(
                    "No turnoutd is running for {}. Set it up with `turnoutd join <hub-url>` (it then runs in the background), or start it with `turnoutd run`, or let the app run the node.",
                    seen.state_dir.display()
                ),
            },
            NodeMode::Off => Plan::Off,
        },
    }
}

/// Is `daemon.lock` in `state_dir` held, and by whom? Never takes it for longer than the look.
pub fn lock_state(state_dir: &Path) -> Lock {
    let path = state_dir.join(crate::LOCK_FILE);
    let Ok(file) = std::fs::OpenOptions::new().read(true).open(&path) else {
        return Lock::Free;
    };
    match file.try_lock_shared() {
        Ok(()) => Lock::Free,
        Err(std::fs::TryLockError::WouldBlock) => Lock::Held(read_lock_info(&path)),
        // No locks on this file system: the socket alone has to tell.
        Err(std::fs::TryLockError::Error(_)) => Lock::Free,
    }
}

fn read_lock_info(path: &Path) -> Option<LockInfo> {
    serde_json::from_str(std::fs::read_to_string(path).ok()?.trim()).ok()
}

/// Look at `cfg`'s socket and state dir, and at the socket the lock holder names.
pub async fn look(cfg: &DaemonConfig) -> Seen {
    let socket = cfg.socket_path();
    let state_dir = cfg.state_dir();
    let mut seen = Seen {
        answer: None,
        lock: Lock::Free,
        socket: socket.clone(),
        state_dir: state_dir.clone(),
    };
    if let Some(ping) = ipc::ping(&socket).await {
        seen.answer = Some(Answer { socket, ping });
        return seen;
    }
    let dir = state_dir.clone();
    seen.lock = tokio::task::spawn_blocking(move || lock_state(&dir))
        .await
        .unwrap_or(Lock::Free);
    if let Lock::Held(Some(h)) = &seen.lock
        && h.socket != seen.socket
        && let Some(ping) = ipc::ping(&h.socket).await
    {
        seen.answer = Some(Answer {
            socket: h.socket.clone(),
            ping,
        });
    }
    seen
}

/// Handle to the daemon running inside this process (the desktop app keeps it while the window
/// is hidden to the tray).
pub struct DaemonHandle {
    pub shutdown: CancellationToken,
    pub join: tokio::task::JoinHandle<anyhow::Result<()>>,
}

impl DaemonHandle {
    pub async fn stop(self) -> anyhow::Result<()> {
        self.shutdown.cancel();
        self.join.await?
    }
}

/// Start the daemon inside this process and wait (≤ 5 s) until it answers. An error = it stopped
/// at once (e.g. another daemon took the state dir first).
pub async fn start_in_process(cfg: DaemonConfig) -> anyhow::Result<DaemonHandle> {
    let socket = cfg.socket_path();
    let shutdown = CancellationToken::new();
    let join = tokio::spawn(crate::run(cfg, shutdown.clone()));
    for _ in 0..100 {
        if join.is_finished() || ipc::probe(&socket).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    if join.is_finished() {
        return match join.await? {
            Ok(()) => anyhow::bail!("the node stopped right after starting"),
            Err(e) => Err(e),
        };
    }
    Ok(DaemonHandle { shutdown, join })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ping(build: &str, state_dir: &str) -> PingInfo {
        PingInfo {
            pid: 42,
            version: build.into(),
            state_dir: state_dir.into(),
            socket: "/run/t/daemon.sock".into(),
        }
    }

    fn seen(answer: Option<PingInfo>, lock: Lock) -> Seen {
        Seen {
            answer: answer.map(|ping| Answer {
                socket: "/run/t/daemon.sock".into(),
                ping,
            }),
            lock,
            socket: "/run/t/daemon.sock".into(),
            state_dir: "/s".into(),
        }
    }

    const ALL: [NodeMode; 3] = [NodeMode::Auto, NodeMode::External, NodeMode::Off];

    #[test]
    fn an_answering_daemon_is_used_in_every_mode() {
        for mode in ALL {
            let plan = decide(
                mode,
                &seen(Some(ping(crate::BUILD, "/s")), Lock::Free),
                Duration::ZERO,
            );
            assert!(
                matches!(&plan, Plan::Attach { warnings, .. } if warnings.is_empty()),
                "{mode:?}: {plan:?}"
            );
        }
    }

    #[test]
    fn other_sources_and_another_state_dir_are_said() {
        let Plan::Attach { warnings, .. } = decide(
            NodeMode::Auto,
            &seen(Some(ping("0.1.0+other", "/elsewhere")), Lock::Free),
            Duration::ZERO,
        ) else {
            panic!()
        };
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].contains("other sources"));
        assert!(warnings[1].contains("/elsewhere"));
    }

    #[test]
    fn nothing_running_depends_on_the_mode() {
        let s = seen(None, Lock::Free);
        assert_eq!(decide(NodeMode::Auto, &s, Duration::ZERO), Plan::RunInApp);
        assert!(matches!(
            decide(NodeMode::External, &s, Duration::ZERO),
            Plan::Absent { problem } if problem.contains("turnoutd join")
        ));
        assert_eq!(decide(NodeMode::Off, &s, Duration::ZERO), Plan::Off);
    }

    #[test]
    fn a_starting_daemon_is_waited_for_then_called_stuck() {
        let holder = LockInfo {
            pid: 7,
            socket: "/other/daemon.sock".into(),
            build: crate::BUILD.into(),
        };
        let s = seen(None, Lock::Held(Some(holder.clone())));
        for mode in ALL {
            // Never a second daemon in the app while one holds the state dir.
            assert_eq!(
                decide(mode, &s, Duration::from_secs(1)),
                Plan::Wait {
                    holder: Some(holder.clone())
                }
            );
            let Plan::Stuck { problem } = decide(mode, &s, STARTUP_GRACE) else {
                panic!()
            };
            assert!(
                problem.contains("pid 7") && problem.contains("/other/daemon.sock"),
                "{problem}"
            );
        }
        let anon = seen(None, Lock::Held(None));
        assert!(matches!(
            decide(NodeMode::Auto, &anon, STARTUP_GRACE),
            Plan::Stuck { problem } if problem.starts_with("Another process")
        ));
    }

    #[test]
    fn modes_parse() {
        assert_eq!("".parse::<NodeMode>(), Ok(NodeMode::Auto));
        assert_eq!(" External".parse::<NodeMode>(), Ok(NodeMode::External));
        assert_eq!("off".parse::<NodeMode>(), Ok(NodeMode::Off));
        assert!("in_app".parse::<NodeMode>().is_err());
    }

    fn quiet_cfg(home: &Path) -> DaemonConfig {
        let mut cfg = DaemonConfig::for_home(home);
        cfg.hub_endpoint_id = None;
        cfg.hub_endpoint_file = None;
        cfg.hub_url = None;
        cfg.api_token = None;
        cfg.host_sandboxes = false;
        cfg.code_root = home.join("code");
        cfg
    }

    #[tokio::test]
    async fn in_app_then_found_by_a_second_look_also_on_another_socket() {
        let home = tempfile::tempdir().unwrap();
        let cfg = quiet_cfg(home.path());
        let first = look(&cfg).await;
        assert_eq!(
            (first.answer.clone(), first.lock.clone()),
            (None, Lock::Free)
        );
        assert_eq!(
            decide(NodeMode::Auto, &first, Duration::ZERO),
            Plan::RunInApp
        );

        let handle = start_in_process(cfg.clone()).await.unwrap();
        let again = look(&cfg).await;
        let Plan::Attach {
            socket,
            ping,
            warnings,
        } = decide(NodeMode::Auto, &again, Duration::ZERO)
        else {
            panic!("{again:?}")
        };
        assert_eq!(socket, cfg.socket_path());
        assert_eq!(ping.pid, std::process::id());
        assert_eq!(ping.socket, cfg.socket_path().display().to_string());
        assert!(warnings.is_empty(), "{warnings:?}");

        // Another session with another runtime dir finds it through daemon.lock.
        let mut other = cfg.clone();
        other.runtime_dir = Some(home.path().join("elsewhere"));
        let seen = look(&other).await;
        assert!(
            matches!(&seen.lock, Lock::Held(Some(h)) if h.socket == cfg.socket_path()),
            "{seen:?}"
        );
        assert!(matches!(
            decide(NodeMode::Auto, &seen, Duration::ZERO),
            Plan::Attach { socket, .. } if socket == cfg.socket_path()
        ));
        // A second daemon there loses cleanly.
        let err = start_in_process(other).await.err().expect("refused");
        assert!(err.to_string().contains("already using"), "{err}");

        handle.stop().await.unwrap();
        let after = look(&cfg).await;
        assert_eq!((after.answer, after.lock), (None, Lock::Free));
    }

    #[tokio::test]
    async fn a_stale_socket_is_not_a_daemon() {
        let home = tempfile::tempdir().unwrap();
        let cfg = quiet_cfg(home.path());
        std::fs::create_dir_all(cfg.runtime_dir()).unwrap();
        drop(std::os::unix::net::UnixListener::bind(cfg.socket_path()).unwrap());
        assert!(cfg.socket_path().exists());
        // A stale lock file without a holder, too.
        std::fs::write(
            cfg.state_dir().join(crate::LOCK_FILE),
            r#"{"pid":1,"socket":"/nope","build":"x"}"#,
        )
        .unwrap();
        let seen = look(&cfg).await;
        assert_eq!((seen.answer.clone(), seen.lock.clone()), (None, Lock::Free));
        assert_eq!(
            decide(NodeMode::Auto, &seen, Duration::ZERO),
            Plan::RunInApp
        );
        let handle = start_in_process(cfg.clone()).await.unwrap();
        assert!(ipc::probe(&cfg.socket_path()).await);
        handle.stop().await.unwrap();
    }
}
