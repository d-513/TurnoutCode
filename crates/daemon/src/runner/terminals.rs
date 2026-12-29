//! Terminals: shells on a branch's folder on this node ([`turnout_protocol::terminals`]), not on
//! a chat.
//!
//! The Hub asks for one with `HubRequest::OpenTerminal` once the branch is this node's; the folder
//! is made ready as for a chat ([`Runner::open_terminal`]), and the answer comes at once (state
//! `preparing`). Then, in the background, the folder's Nix environment ([`super::nixenv`]) and its
//! `setup_cmd` (once per folder, shared with chats and applications), whose progress is written
//! into the terminal, and the user's shell in a PTY ([`super::pty`]).
//!
//! A terminal is owned like a chat is, by its id ([`TerminalId::owner`]): it has a port block of its
//! own (`$TURNOUT_PORT_RANGE_START`–`$TURNOUT_PORT_RANGE_END`, `TURNOUT_CHAT_ID`) and its shell's process group, so what listens in it is found
//! by the scan and reported as the owner's `DaemonEvent::Ports`, and stopping it stops all of that
//! ([`super::ports::Ports::leave`]). Its output is a ring replayed to every new attachment.
//!
//! Memory only: a daemon that ends takes its shells with it. A terminal ends when its shell does
//! (it stays, `exited`, until closed or [`ENDED_KEPT`] newer ended ones push it out), when it is
//! closed, and when its branch leaves this node ([`Terminals::close_branch`]: it is forgotten).

use super::{OnePer, Runner, nixenv, ports::Ports, pty, run_setup_once, workspace};
use crate::{hub_client::HubLink, local_cache::LocalCache};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use turnout_protocol::{
    ids::{ProjectId, TerminalId},
    now_ms,
    rpc::DaemonEvent,
    terminals::{ENDED_KEPT, OpenTerminalSpec, Terminal, TerminalState, free_number},
};

/// Terminals on a node that have not ended. More are refused.
pub const LIVE_MAX: usize = 40;

#[derive(Debug, thiserror::Error)]
pub enum TerminalError {
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Busy(String),
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

struct Term {
    info: Terminal,
    output: pty::OutputLog,
    pty: Option<Arc<pty::PtySession>>,
    size: (u16, u16),
    /// Ends the preparation, or the shell.
    cancel: CancellationToken,
}

pub struct Terminals {
    link: HubLink,
    cache: LocalCache,
    ports: Arc<Ports>,
    nix: nixenv::NixEnvs,
    /// A folder's `setup_cmd` runs once at a time, shared with chats and applications.
    folders: OnePer<PathBuf>,
    ring_bytes: usize,
    /// What runs in a terminal; `None`: the user's shell. Tests set one.
    program: Option<Vec<String>>,
    all: Mutex<HashMap<TerminalId, Term>>,
}

/// Text of Turnout's own in a terminal: dim, on lines of their own.
fn note(text: &str) -> Vec<u8> {
    let body = text.trim_end().replace('\n', "\r\n");
    format!("\x1b[2m{body}\x1b[0m\r\n").into_bytes()
}

/// Output of a program (setup) as a terminal shows it.
fn lines(text: &str) -> Vec<u8> {
    let t = text.trim_end();
    if t.is_empty() {
        return Vec::new();
    }
    format!("{}\r\n", t.replace("\r\n", "\n").replace('\n', "\r\n")).into_bytes()
}

impl Terminals {
    pub(super) fn new(
        link: HubLink,
        cache: LocalCache,
        ports: Arc<Ports>,
        nix: nixenv::NixEnvs,
        folders: OnePer<PathBuf>,
        ring_bytes: usize,
    ) -> Arc<Self> {
        Arc::new(Self {
            link,
            cache,
            ports,
            nix,
            folders,
            ring_bytes,
            program: None,
            all: Default::default(),
        })
    }

    pub fn get(&self, id: TerminalId) -> Option<Terminal> {
        self.all.lock().unwrap().get(&id).map(|t| t.info.clone())
    }

    /// The terminals of a branch, oldest first.
    pub fn on_branch(&self, project: ProjectId, branch: &str) -> Vec<Terminal> {
        let mut v: Vec<Terminal> = self
            .all
            .lock()
            .unwrap()
            .values()
            .filter(|t| t.info.project_id == project && t.info.branch == branch)
            .map(|t| t.info.clone())
            .collect();
        v.sort_by_key(|t| (t.started_at, t.number));
        v
    }

    /// A new terminal in the folder; the shell comes in the background.
    pub async fn open(
        self: &Arc<Self>,
        ws: &workspace::WorkspaceInfo,
    ) -> Result<Terminal, TerminalError> {
        let id = TerminalId::new();
        let node_id = self.cache.node_id().await?.unwrap_or_default();
        let (info, dropped) = {
            let mut all = self.all.lock().unwrap();
            if all
                .values()
                .filter(|t| t.info.state != TerminalState::Exited)
                .count()
                >= LIVE_MAX
            {
                return Err(TerminalError::Busy(format!(
                    "{LIVE_MAX} terminals are open on this node already"
                )));
            }
            let number = free_number(
                all.values()
                    .filter(|t| {
                        t.info.project_id == ws.project_id
                            && t.info.branch == ws.branch
                            && t.info.state != TerminalState::Exited
                    })
                    .map(|t| t.info.number),
            );
            let info = Terminal {
                id,
                project_id: ws.project_id,
                branch: ws.branch.clone(),
                node_id,
                number,
                shell: self
                    .program
                    .as_ref()
                    .and_then(|p| p.first().cloned())
                    .unwrap_or_else(pty::PtySession::user_shell),
                state: TerminalState::Preparing,
                exit_code: None,
                reason: None,
                started_at: now_ms(),
                ended_at: None,
                ports: None,
            };
            all.insert(
                id,
                Term {
                    info: info.clone(),
                    output: pty::OutputLog::new(self.ring_bytes),
                    pty: None,
                    size: (80, 24),
                    cancel: CancellationToken::new(),
                },
            );
            (info, Self::too_many_ended(&mut all))
        };
        for gone in dropped {
            self.gone(gone).await;
        }
        self.link.emit(DaemonEvent::Terminal(info.clone())).await;
        let (this, folder, env) = (self.clone(), ws.path.clone(), ws.env());
        tokio::spawn(async move { this.drive(id, folder, env).await });
        Ok(info)
    }

    /// Ended terminals beyond [`ENDED_KEPT`], oldest first, taken out.
    fn too_many_ended(all: &mut HashMap<TerminalId, Term>) -> Vec<TerminalId> {
        let mut ended: Vec<(i64, TerminalId)> = all
            .values()
            .filter(|t| t.info.state == TerminalState::Exited)
            .map(|t| (t.info.ended_at.unwrap_or(0), t.info.id))
            .collect();
        ended.sort();
        let extra = ended.len().saturating_sub(ENDED_KEPT);
        ended
            .into_iter()
            .take(extra)
            .map(|(_, id)| {
                all.remove(&id);
                id
            })
            .collect()
    }

    async fn gone(&self, id: TerminalId) {
        self.ports.leave(id.owner());
        self.link
            .emit(DaemonEvent::TerminalGone { terminal_id: id })
            .await;
    }

    /// Change the terminal and tell the Hub.
    async fn publish(&self, id: TerminalId, f: impl FnOnce(&mut Term)) {
        let info = {
            let mut all = self.all.lock().unwrap();
            let Some(t) = all.get_mut(&id) else { return };
            f(t);
            t.info.clone()
        };
        self.link.emit(DaemonEvent::Terminal(info)).await;
    }

    fn write(&self, id: TerminalId, bytes: &[u8]) {
        if let Some(t) = self.all.lock().unwrap().get(&id) {
            t.output.push(bytes);
        }
    }

    /// Environment, setup, shell; then wait for the shell to end.
    async fn drive(
        self: Arc<Self>,
        id: TerminalId,
        folder: PathBuf,
        folder_env: Vec<(String, String)>,
    ) {
        let Some((project, cancel, output)) = self
            .all
            .lock()
            .unwrap()
            .get(&id)
            .map(|t| (t.info.project_id, t.cancel.clone(), t.output.clone()))
        else {
            return;
        };
        let owner = id.owner();
        let started = tokio::select! {
            r = self.bring_up(id, project, &folder, folder_env) => r,
            () = cancel.cancelled() => return,
        };
        let session = match started {
            Ok(s) => s,
            Err(why) => {
                self.write(id, &note(&format!("The shell could not start: {why}")));
                output.close();
                self.ports.leave(owner);
                self.publish(id, |t| {
                    t.info.state = TerminalState::Exited;
                    t.info.reason = Some(why);
                    t.info.ended_at = Some(now_ms());
                })
                .await;
                return;
            }
        };
        // The shell's output ends with it (the reader closes the log).
        let mut live = output.attach().live;
        tokio::select! {
            () = async {
                if let Some(rx) = live.as_mut() {
                    while !matches!(rx.recv().await, Err(tokio::sync::broadcast::error::RecvError::Closed)) {}
                }
            } => {}
            () = cancel.cancelled() => {
                session.kill();
                return;
            }
        }
        // Reaped a moment after its output ends.
        let mut code = None;
        for _ in 0..20 {
            if !session.is_alive() {
                code = session.exit_code();
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        // What it left running in its group goes with it.
        self.ports.leave(owner);
        self.publish(id, |t| {
            t.info.state = TerminalState::Exited;
            t.info.exit_code = code;
            t.info.ended_at = Some(now_ms());
            t.pty = None;
        })
        .await;
    }

    async fn bring_up(
        &self,
        id: TerminalId,
        project: ProjectId,
        folder: &std::path::Path,
        folder_env: Vec<(String, String)>,
    ) -> Result<Arc<pty::PtySession>, String> {
        let owner = id.owner();
        self.ports
            .acquire(owner, project)
            .await
            .map_err(|e| format!("{e:#}"))?;
        let cfg = workspace::load_repo_config(folder)
            .await
            .unwrap_or_else(|e| {
                self.write(id, &note(&format!(".turnout.toml has a mistake: {e}")));
                Default::default()
            });
        let mut env: Vec<(String, String)> = vec![];
        if let Some(choice) = nixenv::choose(&cfg.env, folder) {
            let key = nixenv::key(&choice, &cfg.env, folder);
            let what = choice.describe();
            if !self.nix.is_ready(folder, &key) {
                self.write(id, &note(&format!("Preparing {what}")));
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
                let said = async {
                    while let Some(t) = rx.recv().await {
                        self.write(id, &note(&t));
                    }
                };
                let (made, ()) = tokio::join!(self.nix.resolve(folder, &choice, &key, tx), said);
                if let Err(e) = made {
                    // Like a chat: the plain environment, and it says so.
                    self.write(id, &note(&format!("{}\n{}", e.title(&what), e.detail())));
                }
            }
            env.extend(self.nix.vars(folder));
        }
        env.extend(folder_env);
        env.extend(self.ports.env(owner));
        env.push(("TURNOUT_TERMINAL_ID".into(), id.to_string()));

        if let Some(setup) = cfg.setup_cmd.clone().filter(|c| !c.trim().is_empty()) {
            let key = super::setup_key(folder);
            let ports = self.ports.clone();
            let begin = async || self.write(id, &note(&format!("Setup: {setup}")));
            let result = run_setup_once(
                &self.folders,
                &self.cache,
                (&setup, &key),
                (folder, &env),
                begin,
                |g| ports.groups.add(owner, g as i32),
            )
            .await;
            match result {
                Some(Ok(out)) => self.write(id, &lines(&out)),
                Some(Err(out)) => {
                    self.write(id, &lines(&out));
                    self.write(id, &note("Setup failed. Starting the shell anyway."));
                }
                None => {}
            }
        }

        let (output, size) = {
            let all = self.all.lock().unwrap();
            let t = all.get(&id).ok_or("the terminal was closed")?;
            (t.output.clone(), t.size)
        };
        let session = pty::PtySession::spawn(folder, &env, self.program.as_deref(), size, output)
            .map_err(|e| format!("{e:#}"))?;
        if let Some(pid) = session.pid() {
            // A session of its own: its group is the shell's.
            self.ports.groups.add(owner, pid as i32);
        }
        // Resized while it was being prepared.
        let now = self.all.lock().unwrap().get(&id).map(|t| t.size);
        if let Some((c, r)) = now.filter(|s| *s != size) {
            let _ = session.resize(c, r);
        }
        self.publish(id, |t| {
            t.pty = Some(session.clone());
            t.info.state = TerminalState::Running;
        })
        .await;
        self.ports.kick();
        tracing::info!(%id, "terminal started");
        Ok(session)
    }

    pub fn resize(&self, id: TerminalId, cols: u16, rows: u16) -> Result<(), TerminalError> {
        let mut all = self.all.lock().unwrap();
        let t = all
            .get_mut(&id)
            .ok_or_else(|| TerminalError::NotFound(format!("no terminal {id} on this node")))?;
        t.size = (cols, rows);
        if let Some(p) = &t.pty {
            p.resize(cols, rows)?;
        }
        Ok(())
    }

    /// Somebody attaches: replay, then live, input to the shell (dropped while it is prepared).
    pub async fn attach<R, W>(
        &self,
        id: TerminalId,
        (cols, rows): (u16, u16),
        r: R,
        w: W,
    ) -> anyhow::Result<()>
    where
        R: tokio::io::AsyncRead + Unpin + Send,
        W: tokio::io::AsyncWrite + Unpin + Send,
    {
        let output = {
            let all = self.all.lock().unwrap();
            let t = all
                .get(&id)
                .ok_or_else(|| anyhow::anyhow!("no terminal {id} on this node"))?;
            t.output.clone()
        };
        let _ = self.resize(id, cols, rows);
        let input = |b: &[u8]| -> anyhow::Result<()> {
            let pty = self
                .all
                .lock()
                .unwrap()
                .get(&id)
                .and_then(|t| t.pty.clone());
            match pty {
                Some(p) => p.write(b),
                None => Ok(()),
            }
        };
        pty::bridge(&output, input, r, w).await
    }

    /// End a terminal and forget it.
    pub async fn close(&self, id: TerminalId) -> Result<(), TerminalError> {
        let t = self
            .all
            .lock()
            .unwrap()
            .remove(&id)
            .ok_or_else(|| TerminalError::NotFound(format!("no terminal {id} on this node")))?;
        t.cancel.cancel();
        if let Some(p) = &t.pty {
            p.kill();
        }
        t.output.close();
        self.gone(id).await;
        Ok(())
    }

    /// The branch leaves this node (handed over, revoked, its folder deleted): its terminals end
    /// and are forgotten.
    pub async fn close_branch(&self, project: ProjectId, branch: &str) {
        for t in self.on_branch(project, branch) {
            let _ = self.close(t.id).await;
        }
    }

    /// Say it all again (the Hub has forgotten what this node has).
    pub async fn report_all(&self) {
        let all: Vec<Terminal> = self
            .all
            .lock()
            .unwrap()
            .values()
            .map(|t| t.info.clone())
            .collect();
        for t in all {
            self.link.emit(DaemonEvent::Terminal(t)).await;
        }
    }
}

impl Runner {
    /// `HubRequest::OpenTerminal`: the folder as for a chat, then a terminal in it.
    pub(super) async fn open_terminal(
        &self,
        spec: OpenTerminalSpec,
    ) -> Result<Terminal, TerminalError> {
        let project = &spec.project;
        self.free_branch(project.id, &spec.branch)
            .await
            .map_err(|e| TerminalError::Busy(format!("{e:#}")))?;
        let ws = self
            .prepare_folder(
                project,
                &spec.branch,
                None,
                spec.restore_snapshot.as_ref(),
                spec.lease_epoch,
            )
            .await?;
        // As for a chat: what changes in the folder reaches the Hub.
        if let Err(e) = self.cas.watch(project.id, &spec.branch, &ws.path) {
            tracing::warn!(error = %e, "cas watcher failed to start");
        }
        self.follow_branches(project.id, &ws.path).await;
        self.terminals.open(&ws).await
    }
}

#[cfg(test)]
mod tests;
