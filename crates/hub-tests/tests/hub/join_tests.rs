//! `turnoutd join` against a real Hub: the join token or API token enrolls the computer, the Hub's
//! address lands in `settings.json`, the node key stays, and the background service is registered
//! (here through a recording stand-in for `systemctl`; nothing real is started). All folders are
//! temporary: this never touches the developer's own `~/.config`.

use crate::real::{self, TOKEN, hub};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use turnout_daemon::config::{DaemonConfig, SavedSettings};
use turnout_daemon::join::{self, JoinOptions, LeaveService, ServiceStep};
use turnout_daemon::service::{Ctl, CtlOutput, Kind, Service, Spec};

/// Records what would have been run; every call succeeds.
#[derive(Default)]
struct Recorder(Mutex<Vec<String>>);

impl Ctl for Recorder {
    fn run(&self, program: &str, args: &[&str]) -> std::io::Result<CtlOutput> {
        self.0
            .lock()
            .unwrap()
            .push(format!("{program} {}", args.join(" ")));
        Ok(CtlOutput {
            ok: true,
            text: String::new(),
        })
    }
}

fn spec() -> Spec {
    Spec {
        exe: "/opt/turnout/bin/turnoutd".into(),
        env: vec![("PATH".into(), "/opt/agents/bin:/usr/bin".into())],
        log: "/nonexistent/turnoutd.log".into(),
    }
}

/// A computer: its own home (settings, state, socket) and unit folder.
struct Computer {
    dir: tempfile::TempDir,
}

impl Computer {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }
    fn cfg(&self) -> DaemonConfig {
        let mut cfg = DaemonConfig::for_home(self.dir.path().join("home"));
        // Whatever the developer's shell exports.
        cfg.hub_url = None;
        cfg.api_token = None;
        cfg.join_token = None;
        // Looking for Podman and Firecracker takes most of a second, and nothing here needs them.
        cfg.host_sandboxes = false;
        cfg
    }
    fn unit(&self) -> PathBuf {
        self.dir.path().join("systemd/user/turnoutd.service")
    }
    fn service<'a>(&self, ctl: &'a Recorder) -> Service<'a> {
        Service::at(
            Kind::Systemd,
            self.unit(),
            vec![self.dir.path().join("etc/turnoutd.service")],
            ctl,
            spec(),
        )
    }
}

/// The Hub's address as a user types it (the harness's `url` carries the API prefix).
fn address(hub: &real::Hub) -> String {
    hub.url.trim_end_matches("/api/v1").to_owned()
}

/// The Hub lists its direct addresses a moment after it starts; a node dials them (no relay here).
async fn addresses_known(hub: &real::Hub) {
    for _ in 0..200 {
        let (_, health) = hub.call("GET", "/health", None).await;
        if health["addrs"].as_array().is_some_and(|a| !a.is_empty()) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the Hub reports no addresses");
}

fn all_text(dir: &Path) -> String {
    fn walk(dir: &Path, out: &mut String) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if let Ok(s) = std::fs::read_to_string(&p) {
                out.push_str(&s);
            }
        }
    }
    let mut out = String::new();
    walk(dir, &mut out);
    out
}

#[test]
fn join_with_a_token_enrolls_registers_and_leave_undoes_it() {
    real::run(None, async {
        let hub = hub().await;
        addresses_known(&hub).await;
        let pc = Computer::new();
        let ctl = Recorder::default();
        let token = hub.sched_join_token("laptop").await;

        let joined = join::join(
            pc.cfg(),
            JoinOptions {
                hub_url: format!("{}/", address(&hub)),
                join_token: Some(token.clone()),
                node_name: Some("laptop".into()),
                host_sandboxes: Some(false),
                ..Default::default()
            },
            Some(&pc.service(&ctl)),
        )
        .await
        .unwrap();

        // The Hub knows it.
        assert!(joined.connected);
        let nodes = hub.get("/nodes").await;
        let node = nodes
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["name"] == "laptop")
            .expect("the Hub lists the node");
        assert_eq!(node["id"], joined.node_id.unwrap().to_string());

        // What a later `turnoutd run` needs, and nothing secret.
        let cfg = pc.cfg();
        let saved = SavedSettings::load(&cfg.config_dir()).unwrap();
        assert_eq!(saved.hub_url.as_deref(), Some(address(&hub).as_str()));
        assert_eq!(saved.node_name.as_deref(), Some("laptop"));
        assert_eq!(saved.host_sandboxes, Some(false));
        assert_eq!(saved.run_chats, None);
        assert!(cfg.node_key_path().exists());
        let everything = all_text(pc.dir.path());
        assert!(
            !everything.contains(&token),
            "the join token is never stored"
        );
        assert!(!everything.contains(TOKEN), "the API token is never stored");

        // The service: registered, enabled, started, running this program.
        let ServiceStep::Registered { path, .. } = &joined.service else {
            panic!("{:?}", joined.service)
        };
        assert_eq!(path, &pc.unit());
        let unit = std::fs::read_to_string(pc.unit()).unwrap();
        assert!(
            unit.contains("ExecStart=\"/opt/turnout/bin/turnoutd\" run"),
            "{unit}"
        );
        assert!(
            unit.contains("Environment=\"PATH=/opt/agents/bin:/usr/bin\""),
            "{unit}"
        );
        assert_eq!(
            *ctl.0.lock().unwrap(),
            [
                "systemctl --user daemon-reload",
                "systemctl --user enable turnoutd.service",
                "systemctl --user restart turnoutd.service",
            ]
        );
        let text = joined.render();
        assert!(text.contains("Joined"), "{text}");
        assert!(text.contains("journalctl --user -u turnoutd"), "{text}");

        // Status: registered, has a node id, no daemon here.
        let status = join::status(&pc.cfg().with_saved_settings(), Ok(&pc.service(&ctl))).await;
        let text = status.render();
        assert!(text.contains(&address(&hub)), "{text}");
        assert!(text.contains("registered by turnoutd join"), "{text}");
        assert!(text.contains("Running   no"), "{text}");
        assert_eq!(status.node_id, joined.node_id);

        // Leave: the unit goes, the identity stays.
        let left = join::leave(&pc.cfg(), false, Some(&pc.service(&ctl)))
            .await
            .unwrap();
        assert_eq!(left.service, LeaveService::Removed(pc.unit()));
        assert!(!pc.unit().exists());
        assert!(pc.cfg().node_key_path().exists());
        assert!(
            ctl.0
                .lock()
                .unwrap()
                .iter()
                .any(|c| c == "systemctl --user disable --now turnoutd.service")
        );

        // Joining again needs no token: the Hub knows the key.
        let again = join::join(
            pc.cfg().with_saved_settings(),
            JoinOptions {
                hub_url: address(&hub),
                ..Default::default()
            },
            Some(&pc.service(&ctl)),
        )
        .await
        .unwrap();
        assert_eq!(again.node_id, joined.node_id);
        assert!(pc.unit().exists());

        // Forgetting drops the Hub and the identity.
        join::leave(&pc.cfg(), true, Some(&pc.service(&ctl)))
            .await
            .unwrap();
        let saved = SavedSettings::load(&pc.cfg().config_dir()).unwrap();
        assert_eq!(saved.hub_url, None);
        assert!(!pc.cfg().node_key_path().exists());
    });
}

#[test]
fn join_with_the_api_token_and_without_a_service() {
    real::run(None, async {
        let hub = hub().await;
        addresses_known(&hub).await;
        let pc = Computer::new();

        let joined = join::join(
            pc.cfg(),
            JoinOptions {
                hub_url: address(&hub),
                api_token: Some(TOKEN.into()),
                node_name: Some("server".into()),
                run_chats: Some(false),
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap();
        assert_eq!(joined.service, ServiceStep::Skipped);
        assert!(!pc.unit().exists());
        assert!(!all_text(pc.dir.path()).contains(TOKEN));
        let saved = SavedSettings::load(&pc.cfg().config_dir()).unwrap();
        assert_eq!(saved.run_chats, Some(false));
        let nodes = hub.get("/nodes").await;
        assert!(
            nodes
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n["name"] == "server")
        );
        assert!(joined.render().contains("turnoutd run"));
    });
}

#[test]
fn join_errors_say_what_to_do() {
    real::run(None, async {
        let hub = hub().await;
        addresses_known(&hub).await;

        // Never joined, nothing to join with.
        let pc = Computer::new();
        let e = join::join(
            pc.cfg(),
            JoinOptions {
                hub_url: address(&hub),
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(e.contains("needs a join token"), "{e}");
        assert!(e.contains("--join-token"), "{e}");

        // A used token.
        let token = hub.sched_join_token("a").await;
        let opts = |t: &str| JoinOptions {
            hub_url: address(&hub),
            join_token: Some(t.to_owned()),
            ..Default::default()
        };
        join::join(pc.cfg(), opts(&token), None).await.unwrap();
        let other = Computer::new();
        let e = join::join(other.cfg(), opts(&token), None)
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("refused"), "{e}");
        assert!(e.contains("new one"), "{e}");
        // Failed joins leave nothing registered.
        assert!(!other.cfg().settings_path().exists());

        // A wrong API token.
        let e = join::join(
            other.cfg(),
            JoinOptions {
                hub_url: address(&hub),
                api_token: Some("nope".into()),
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(e.contains("API token"), "{e}");
    });
}

#[test]
fn a_unit_from_a_module_is_left_alone() {
    real::run(None, async {
        let hub = hub().await;
        addresses_known(&hub).await;
        let pc = Computer::new();
        let ctl = Recorder::default();
        std::fs::create_dir_all(pc.dir.path().join("etc")).unwrap();
        std::fs::write(pc.dir.path().join("etc/turnoutd.service"), "[Service]\n").unwrap();

        let joined = join::join(
            pc.cfg(),
            JoinOptions {
                hub_url: address(&hub),
                join_token: Some(hub.sched_join_token("nix").await),
                ..Default::default()
            },
            Some(&pc.service(&ctl)),
        )
        .await
        .unwrap();
        assert!(matches!(joined.service, ServiceStep::Elsewhere { .. }));
        assert!(!pc.unit().exists());
        assert!(ctl.0.lock().unwrap().is_empty());
        assert!(
            SavedSettings::load(&pc.cfg().config_dir())
                .unwrap()
                .hub_url
                .is_some()
        );
        assert!(joined.render().contains("only the settings were written"));
    });
}
