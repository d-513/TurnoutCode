//! Language servers for the Code page (AGENTS.md §5.17).
//!
//! A Hub-opened [`StreamHeader::Lsp`](turnout_protocol::rpc::StreamHeader::Lsp) is one viewer of the
//! language server of a (folder, language). The server is a process of this node, found in the folder's
//! Nix environment ([`super::nixenv`]), then on `PATH`, then among the servers Turnout's package ships
//! (`TURNOUT_LSP_PATH`, [`search_path`]); it is never installed. It is shared
//! by the viewers ([`mux`]) and stopped when nobody has been connected for a while (`TURNOUT_LSP_IDLE_SECS`).
//!
//! The messages of the server pass through as they are; the node adds [`LspNote`]s between them.

mod mux;
mod table;
mod wire;

use super::nixenv::{self, NixEnvs};
use mux::{ClientId, Mux, Out};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, BufReader};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use turnout_protocol::lsp::{self, LspNote, LspServer};

/// How long a server that nobody is connected to keeps running (rust-analyzer needs minutes to index).
const IDLE_AFTER: Duration = Duration::from_secs(600);
/// The end of a server's error output that goes into "it stopped".
const STDERR_KEPT: usize = 2000;

pub struct Options {
    pub idle: Duration,
    /// Command lines of the user's own, instead of the table's.
    pub commands: HashMap<LspServer, String>,
    /// `TURNOUT_LSP_PATH`: the folders of the servers Turnout's package ships (Nix: a default set).
    pub shipped: Option<String>,
}

/// Where a server is looked for and what its `PATH` is: the folder's environment (else this process's)
/// first, so a repo's or the user's own server wins, then the ones Turnout ships.
fn search_path(path: &str, shipped: Option<&str>) -> String {
    [path, shipped.unwrap_or_default()]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(":")
}

impl Options {
    /// `lsp_idle_secs`, `lsp_cmd_<kind>`, `lsp_path` (env or `node.toml`).
    pub fn from_env() -> Self {
        use crate::config::{var, var_by_env};
        Self {
            idle: var("lsp_idle_secs")
                .and_then(|s| s.parse().ok())
                .map_or(IDLE_AFTER, Duration::from_secs),
            commands: LspServer::ALL
                .into_iter()
                .filter_map(|k| Some((k, var_by_env(&table::override_var(k))?)))
                .collect(),
            shipped: var("lsp_path"),
        }
    }
}

#[derive(Default)]
struct Slot {
    running: tokio::sync::Mutex<Option<Arc<Running>>>,
}

type Key = (PathBuf, LspServer);

/// The language servers of this node.
#[derive(Clone)]
pub struct Lsps {
    nix: NixEnvs,
    options: Arc<Options>,
    slots: Arc<Mutex<HashMap<Key, Arc<Slot>>>>,
}

/// The viewers of a running server: how to reach them.
struct Viewers {
    mux: Mux,
    to: HashMap<ClientId, mpsc::UnboundedSender<Vec<u8>>>,
    /// Goes up whenever the number of viewers changes, so that a stop that waited can tell it is stale.
    changes: u64,
}

struct Running {
    server: LspServer,
    command: String,
    root: String,
    environment: Option<String>,
    viewers: Mutex<Viewers>,
    to_server: mpsc::UnboundedSender<Vec<u8>>,
    /// Cancelled when the process is gone or is to go.
    dead: CancellationToken,
}

fn bytes(v: &Value) -> Vec<u8> {
    serde_json::to_vec(v).expect("JSON is JSON")
}
fn note_bytes(n: &LspNote) -> Vec<u8> {
    serde_json::to_vec(n).expect("a note is JSON")
}

impl Running {
    fn alive(&self) -> bool {
        !self.dead.is_cancelled()
    }

    fn send(&self, outs: Vec<Out>) {
        let v = self.viewers.lock().unwrap();
        for o in outs {
            match o {
                Out::ToServer(m) => {
                    let _ = self.to_server.send(bytes(&m));
                }
                Out::ToClient(c, m) => {
                    if let Some(tx) = v.to.get(&c) {
                        let _ = tx.send(bytes(&m));
                    }
                }
            }
        }
    }

    fn on_server(&self, message: &[u8]) {
        let Ok(v) = serde_json::from_slice::<Value>(message) else {
            return;
        };
        let outs = self.viewers.lock().unwrap().mux.on_server(v);
        self.send(outs);
    }

    fn on_client(&self, c: ClientId, message: &[u8]) {
        // Not JSON: not for the server either.
        let Ok(v) = serde_json::from_slice::<Value>(message) else {
            return;
        };
        let outs = self.viewers.lock().unwrap().mux.on_client(c, v);
        self.send(outs);
    }

    fn attach(&self, tx: mpsc::UnboundedSender<Vec<u8>>) -> ClientId {
        let mut v = self.viewers.lock().unwrap();
        let c = v.mux.connect();
        v.to.insert(c, tx);
        v.changes += 1;
        c
    }

    /// The viewer is gone. `Some(changes)`: it was the last one.
    fn detach(&self, c: ClientId) -> Option<u64> {
        let outs = {
            let mut v = self.viewers.lock().unwrap();
            v.to.remove(&c);
            v.changes += 1;
            v.mux.disconnect(c)
        };
        self.send(outs);
        let v = self.viewers.lock().unwrap();
        (v.mux.clients() == 0).then_some(v.changes)
    }

    /// The process ended: tell the viewers why.
    fn died(&self, detail: String) {
        let mut v = self.viewers.lock().unwrap();
        if self.dead.is_cancelled() {
            return;
        }
        let note = note_bytes(&LspNote::Failed {
            server: self.server,
            detail,
        });
        for tx in v.to.values() {
            let _ = tx.send(note.clone());
        }
        v.to.clear();
        // After the note: a viewer that sees this ends its stream.
        self.dead.cancel();
    }
}

impl Lsps {
    pub fn new(nix: NixEnvs) -> Self {
        Self::with(nix, Options::from_env())
    }

    pub fn with(nix: NixEnvs, options: Options) -> Self {
        Self {
            nix,
            options: Arc::new(options),
            slots: Default::default(),
        }
    }

    /// Servers that are running now.
    pub fn running(&self) -> Vec<(PathBuf, LspServer)> {
        let slots = self.slots.lock().unwrap();
        slots
            .iter()
            .filter(|(_, s)| {
                s.running
                    .try_lock()
                    .map_or(true, |r| r.as_ref().is_some_and(|r| r.alive()))
            })
            .map(|(k, _)| k.clone())
            .collect()
    }

    /// One viewer of the server for `server` in `folder`, until either side ends.
    pub async fn serve<W, R>(
        &self,
        folder: PathBuf,
        server: LspServer,
        send: W,
        mut recv: R,
    ) -> anyhow::Result<()>
    where
        W: AsyncWrite + Unpin + Send + 'static,
        R: AsyncRead + Unpin + Send,
    {
        let (out, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
        // Everything for the viewer, notes and the server's messages, goes out in one order.
        let writer = tokio::spawn(async move {
            let mut send = send;
            while let Some(m) = rx.recv().await {
                if lsp::write_message(&mut send, &m).await.is_err() {
                    break;
                }
            }
            let _ = tokio::io::AsyncWriteExt::shutdown(&mut send).await;
        });
        let say = |n: LspNote| {
            let _ = out.send(note_bytes(&n));
        };
        say(LspNote::Starting {
            server,
            detail: None,
        });
        let slot = self
            .slots
            .lock()
            .unwrap()
            .entry((folder.clone(), server))
            .or_default()
            .clone();
        let running = {
            let mut held = slot.running.lock().await;
            match held.as_ref().filter(|r| r.alive()) {
                Some(r) => Some(r.clone()),
                None => {
                    let made = self.start(&folder, server, &out).await;
                    if let Some(r) = &made {
                        *held = Some(r.clone());
                    }
                    made
                }
            }
        };
        let Some(running) = running else {
            drop(out);
            let _ = writer.await;
            return Ok(());
        };
        let me = running.attach(out.clone());
        say(LspNote::Ready {
            server,
            command: running.command.clone(),
            root: running.root.clone(),
            environment: running.environment.clone(),
        });
        loop {
            tokio::select! {
                m = lsp::read_message(&mut recv) => match m {
                    Ok(Some(m)) => running.on_client(me, &m),
                    _ => break,
                },
                () = running.dead.cancelled() => break,
            }
        }
        if let Some(changes) = running.detach(me) {
            self.stop_when_idle(&folder, server, &running, changes);
        }
        drop(out);
        let _ = writer.await;
        Ok(())
    }

    /// Stop the server if nobody connects (changes the count) within the idle time.
    fn stop_when_idle(
        &self,
        folder: &Path,
        server: LspServer,
        running: &Arc<Running>,
        changes: u64,
    ) {
        let (this, running, key) = (self.clone(), running.clone(), (folder.to_owned(), server));
        tokio::spawn(async move {
            tokio::select! {
                () = tokio::time::sleep(this.options.idle) => {}
                () = running.dead.cancelled() => return,
            }
            if running.viewers.lock().unwrap().changes == changes {
                tracing::debug!(?key, "stopping an idle language server");
                running.dead.cancel();
                this.slots.lock().unwrap().remove(&key);
            }
        });
    }

    /// Find the command and start it. `None`: it could not be, and the viewer was told.
    async fn start(
        &self,
        folder: &Path,
        server: LspServer,
        out: &mpsc::UnboundedSender<Vec<u8>>,
    ) -> Option<Arc<Running>> {
        let say = |n: LspNote| {
            let _ = out.send(note_bytes(&n));
        };
        let failed = |detail: String| say(LspNote::Failed { server, detail });
        if !folder.is_dir() {
            failed("This branch's folder is not on this computer".into());
            return None;
        }
        let (vars, environment) = self.environment(folder, server, out).await;
        let path = search_path(
            &vars
                .iter()
                .find(|(k, _)| k == "PATH")
                .map(|(_, v)| v.clone())
                .or_else(|| std::env::var("PATH").ok())
                .unwrap_or_default(),
            self.options.shipped.as_deref(),
        );
        let list = table::commands(
            server,
            self.options.commands.get(&server).map(String::as_str),
        );
        let Some((cmd, program)) = table::find(&list, &path) else {
            say(LspNote::Missing {
                server,
                tried: list.iter().map(|c| c.program.clone()).collect(),
            });
            return None;
        };
        let mut child = tokio::process::Command::new(&program);
        child.args(&cmd.args);
        for k in crate::child_env::chat_private_names() {
            child.env_remove(k);
        }
        child
            .envs(vars.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            // The shipped servers' helpers (typescript-language-server's tsserver) are found there too.
            .env("PATH", &path)
            .current_dir(folder)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        let mut child = match child.spawn() {
            Ok(c) => c,
            Err(e) => {
                failed(format!("{} did not start: {e}", cmd.program));
                return None;
            }
        };
        let (stdin, stdout, stderr) = (
            child.stdin.take()?,
            child.stdout.take()?,
            child.stderr.take()?,
        );
        let (to_server, mut from_viewers) = mpsc::unbounded_channel::<Vec<u8>>();
        let root = folder.to_string_lossy().into_owned();
        let running = Arc::new(Running {
            server,
            command: std::iter::once(cmd.program.clone())
                .chain(cmd.args.iter().cloned())
                .collect::<Vec<_>>()
                .join(" "),
            root: root.clone(),
            environment,
            viewers: Mutex::new(Viewers {
                mux: Mux::new(&root),
                to: HashMap::new(),
                changes: 0,
            }),
            to_server,
            dead: CancellationToken::new(),
        });
        tracing::debug!(command = %running.command, folder = %root, "language server started");

        tokio::spawn(async move {
            let mut stdin = stdin;
            while let Some(m) = from_viewers.recv().await {
                if wire::write(&mut stdin, &m).await.is_err() {
                    break;
                }
            }
        });
        let r = running.clone();
        tokio::spawn(async move {
            let mut stdout = BufReader::new(stdout);
            while let Ok(Some(m)) = wire::read(&mut stdout).await {
                r.on_server(&m);
            }
        });
        let tail = Arc::new(Mutex::new(VecDeque::<String>::new()));
        let t = tail.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                tracing::trace!(line = %l, "language server");
                let mut t = t.lock().unwrap();
                t.push_back(l);
                while t.iter().map(|s| s.len() + 1).sum::<usize>() > STDERR_KEPT {
                    t.pop_front();
                }
            }
        });
        let r = running.clone();
        tokio::spawn(async move {
            let status = tokio::select! {
                s = child.wait() => s,
                () = r.dead.cancelled() => {
                    let _ = child.kill().await;
                    return;
                }
            };
            // Its last words are on their way.
            tokio::time::sleep(Duration::from_millis(50)).await;
            let said = tail
                .lock()
                .unwrap()
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join("\n");
            let how = match status {
                Ok(s) => format!("{} stopped ({s})", r.command),
                Err(e) => format!("{} stopped: {e}", r.command),
            };
            r.died(if said.is_empty() {
                how
            } else {
                format!("{how}\n{said}")
            });
        });
        Some(running)
    }

    /// The variables the server runs with: the folder's Nix environment if it declares one (and says so while
    /// it is made), else none. `None` for what it came from: this node's own.
    async fn environment(
        &self,
        folder: &Path,
        server: LspServer,
        out: &mpsc::UnboundedSender<Vec<u8>>,
    ) -> (Vec<(String, String)>, Option<String>) {
        let say = |detail: Option<String>| {
            let _ = out.send(note_bytes(&LspNote::Starting { server, detail }));
        };
        let Ok(cfg) = super::workspace::load_repo_config(folder).await else {
            return (Vec::new(), None);
        };
        let Some(choice) = nixenv::choose(&cfg.env, folder) else {
            return (Vec::new(), None);
        };
        let what = choice.describe();
        let key = nixenv::key(&choice, &cfg.env, folder);
        if !self.nix.is_ready(folder, &key) {
            say(Some(format!("Preparing {what}")));
            let (tx, mut lines) = mpsc::unbounded_channel();
            let made = self.nix.resolve(folder, &choice, &key, tx);
            let told = async {
                while let Some(l) = lines.recv().await {
                    say(Some(l));
                }
            };
            let (made, ()) = tokio::join!(made, told);
            if let Err(e) = made {
                say(Some(e.title(&what)));
                return (Vec::new(), None);
            }
        }
        (self.nix.vars(folder), Some(what))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::AsyncWriteExt;

    /// A server in `sh` that answers `initialize` and `hover`, says what it was sent into `log`, and
    /// stops on `exit`. Works with the tools of macOS too (`dd`, `sed`, `tr`).
    pub(crate) const FAKE: &str = r#"#!/bin/sh
log="$1"
send() { printf 'Content-Length: %s\r\n\r\n%s' "${#1}" "$1"; }
while IFS= read -r line; do
  n=$(printf %s "$line" | tr -dc 0-9)
  case "$line" in Content-Length:*) len=$n ;; esac
  [ "$(printf %s "$line" | tr -d '\r')" = "" ] || continue
  body=$(dd bs=1 count="$len" 2>/dev/null)
  printf '%s\n' "$body" >> "$log"
  method=$(printf %s "$body" | sed -n 's/.*"method":"\([^"]*\)".*/\1/p')
  id=$(printf %s "$body" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$method" in
    initialize) send "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"capabilities\":{\"hoverProvider\":true}}}" ;;
    textDocument/hover) send "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"contents\":\"fake hover\"}}" ;;
    textDocument/didOpen) send "{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/publishDiagnostics\",\"params\":{\"uri\":\"file:///x\",\"diagnostics\":[]}}" ;;
    crash) exit 3 ;;
    exit) exit 0 ;;
  esac
done
"#;

    /// A fake server as the program `name` in a folder of its own; returns (`PATH` entry, log file).
    pub(crate) fn install(dir: &Path, name: &str) -> (PathBuf, PathBuf) {
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = dir.join("received.log");
        let script = bin.join(name);
        std::fs::write(&script, FAKE).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        (script, log)
    }

    type Pipes = (
        tokio::io::WriteHalf<tokio::io::DuplexStream>,
        tokio::io::ReadHalf<tokio::io::DuplexStream>,
    );

    /// A viewer: its stream pair and the task that serves it.
    fn viewer(
        lsps: &Lsps,
        folder: &Path,
        server: LspServer,
    ) -> (Pipes, tokio::task::JoinHandle<anyhow::Result<()>>) {
        let (a, b) = tokio::io::duplex(1 << 16);
        let (daemon_r, daemon_w) = tokio::io::split(a);
        let (hub_r, hub_w) = tokio::io::split(b);
        let l = lsps.clone();
        let folder = folder.to_owned();
        let task = tokio::spawn(async move { l.serve(folder, server, daemon_w, daemon_r).await });
        ((hub_w, hub_r), task)
    }

    async fn say(p: &mut Pipes, json: &str) {
        lsp::write_message(&mut p.0, json.as_bytes()).await.unwrap();
    }
    async fn next(p: &mut Pipes) -> Value {
        let m = tokio::time::timeout(Duration::from_secs(10), lsp::read_message(&mut p.1))
            .await
            .expect("a message in time")
            .unwrap()
            .expect("not ended");
        serde_json::from_slice(&m).unwrap()
    }
    async fn next_non_note(p: &mut Pipes) -> Value {
        loop {
            let m = next(p).await;
            if m.get("turnout").is_none() {
                return m;
            }
        }
    }

    fn lsps(commands: &[(LspServer, &Path)], idle: Duration) -> Lsps {
        let nix = NixEnvs::new(std::env::temp_dir().join("turnout-lsp-test-nix"));
        Lsps::with(
            nix,
            Options {
                idle,
                commands: commands
                    .iter()
                    .map(|(k, p)| {
                        (
                            *k,
                            format!(
                                "{} {}",
                                p.display(),
                                p.parent()
                                    .unwrap()
                                    .parent()
                                    .unwrap()
                                    .join("received.log")
                                    .display()
                            ),
                        )
                    })
                    .collect(),
                shipped: None,
            },
        )
    }

    #[tokio::test]
    async fn a_missing_server_is_said_and_nothing_runs() {
        let dir = tempfile::tempdir().unwrap();
        let l = Lsps::with(
            NixEnvs::new(dir.path().join("nix")),
            Options {
                idle: IDLE_AFTER,
                commands: HashMap::from([(LspServer::Zig, "no-such-zls-anywhere".into())]),
                shipped: None,
            },
        );
        let (mut p, task) = viewer(&l, dir.path(), LspServer::Zig);
        assert_eq!(next(&mut p).await["turnout"], "starting");
        let m = next(&mut p).await;
        assert_eq!(
            (m["turnout"].as_str(), m["tried"][0].as_str()),
            (Some("missing"), Some("no-such-zls-anywhere"))
        );
        task.await.unwrap().unwrap();
        assert!(l.running().is_empty());
        // Not a folder of this computer.
        let (mut p, task) = viewer(&l, &dir.path().join("nope"), LspServer::Zig);
        let _ = next(&mut p).await;
        assert_eq!(next(&mut p).await["turnout"], "failed");
        task.await.unwrap().unwrap();
    }

    #[test]
    fn the_folder_and_the_user_win_over_what_turnout_ships() {
        assert_eq!(
            search_path("/repo/bin:/usr/bin", Some("/nix/store/x-servers/bin")),
            "/repo/bin:/usr/bin:/nix/store/x-servers/bin"
        );
        assert_eq!(search_path("/usr/bin", None), "/usr/bin");
        assert_eq!(search_path("/usr/bin", Some("")), "/usr/bin");
        assert_eq!(search_path("", Some("/s/bin")), "/s/bin");
    }

    #[tokio::test]
    async fn a_server_turnout_ships_is_found_and_started_with_that_path() {
        let dir = tempfile::tempdir().unwrap();
        let (script, _) = install(&dir.path().join("shipped"), "turnout-fake-ls");
        let shipped = script.parent().unwrap().to_owned();
        let l = Lsps::with(
            NixEnvs::new(dir.path().join("nix")),
            Options {
                idle: IDLE_AFTER,
                commands: HashMap::from([(LspServer::Zig, "turnout-fake-ls".into())]),
                shipped: Some(shipped.display().to_string()),
            },
        );
        let folder = dir.path().join("repo");
        std::fs::create_dir_all(&folder).unwrap();
        let (mut p, task) = viewer(&l, &folder, LspServer::Zig);
        let ready = loop {
            let m = next(&mut p).await;
            if m["turnout"] != "starting" {
                break m;
            }
        };
        assert_eq!(ready["turnout"], "ready", "{ready}");
        // Nowhere but in the shipped folder, so starting it means that folder was searched.
        assert_eq!(ready["command"], "turnout-fake-ls");
        drop(p);
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn viewers_share_a_server_that_outlives_them_until_idle() {
        let dir = tempfile::tempdir().unwrap();
        let (script, log) = install(dir.path(), "fake-ls");
        let folder = dir.path().join("work");
        std::fs::create_dir(&folder).unwrap();
        let l = lsps(&[(LspServer::Lua, &script)], Duration::from_millis(400));

        let (mut a, task_a) = viewer(&l, &folder, LspServer::Lua);
        assert_eq!(next(&mut a).await["turnout"], "starting");
        let ready = next(&mut a).await;
        assert_eq!(ready["turnout"], "ready");
        assert_eq!(ready["root"], folder.to_string_lossy().as_ref());
        say(
            &mut a,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#,
        )
        .await;
        let init = next_non_note(&mut a).await;
        assert_eq!(init["id"], 1);
        assert_eq!(init["result"]["capabilities"]["hoverProvider"], true);
        say(
            &mut a,
            r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#,
        )
        .await;
        say(&mut a, r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///x","languageId":"lua","version":1,"text":"x"}}}"#).await;
        assert_eq!(
            next_non_note(&mut a).await["method"],
            "textDocument/publishDiagnostics"
        );

        // A second viewer: the same process (the log has one `initialize`), the server's answer from memory.
        let (mut b, task_b) = viewer(&l, &folder, LspServer::Lua);
        assert_eq!(next(&mut b).await["turnout"], "starting");
        assert_eq!(next(&mut b).await["turnout"], "ready");
        say(
            &mut b,
            r#"{"jsonrpc":"2.0","id":9,"method":"initialize","params":{"capabilities":{}}}"#,
        )
        .await;
        assert_eq!(
            next_non_note(&mut b).await["result"]["capabilities"]["hoverProvider"],
            true
        );
        say(
            &mut b,
            r#"{"jsonrpc":"2.0","id":2,"method":"textDocument/hover","params":{}}"#,
        )
        .await;
        let hover = next_non_note(&mut b).await;
        assert_eq!(
            (hover["id"].as_i64(), hover["result"]["contents"].as_str()),
            (Some(2), Some("fake hover"))
        );
        assert_eq!(l.running().len(), 1);

        // Both leave; the server stays for a moment, then goes.
        drop(a);
        drop(b);
        task_a.await.unwrap().unwrap();
        task_b.await.unwrap().unwrap();
        assert_eq!(l.running().len(), 1);
        for _ in 0..100 {
            if l.running().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(l.running().is_empty(), "stopped when idle");
        let received = std::fs::read_to_string(&log).unwrap();
        assert_eq!(
            received.matches("\"method\":\"initialize\"").count(),
            1,
            "{received}"
        );
        assert!(
            received.contains("\"textDocument/didClose\""),
            "what the viewers had open was closed: {received}"
        );
        assert!(
            received.contains(&format!("\"rootUri\":\"file://{}\"", folder.display())),
            "{received}"
        );
    }

    #[tokio::test]
    async fn a_server_that_dies_says_so_and_the_next_viewer_starts_another() {
        let dir = tempfile::tempdir().unwrap();
        let (script, _log) = install(dir.path(), "fake-ls");
        let folder = dir.path().join("work");
        std::fs::create_dir(&folder).unwrap();
        let l = lsps(&[(LspServer::Zig, &script)], IDLE_AFTER);
        let (mut a, task) = viewer(&l, &folder, LspServer::Zig);
        assert_eq!(next(&mut a).await["turnout"], "starting");
        assert_eq!(next(&mut a).await["turnout"], "ready");
        // The script's `crash` method makes it exit with 3.
        say(&mut a, r#"{"jsonrpc":"2.0","method":"crash","params":{}}"#).await;
        let m = next(&mut a).await;
        assert_eq!(m["turnout"], "failed");
        assert!(m["detail"].as_str().unwrap().contains("stopped"), "{m}");
        task.await.unwrap().unwrap();
        let (mut b, task) = viewer(&l, &folder, LspServer::Zig);
        assert_eq!(next(&mut b).await["turnout"], "starting");
        assert_eq!(next(&mut b).await["turnout"], "ready");
        drop(b);
        task.await.unwrap().unwrap();
        // Not used above, but a stream that ends mid-message is not a panic either.
        let (mut c, task) = viewer(&l, &folder, LspServer::Zig);
        let _ = next(&mut c).await;
        let _ = c.0.write_all(&[0, 0, 0, 9, b'{']).await;
        drop(c);
        task.await.unwrap().unwrap();
    }
}
