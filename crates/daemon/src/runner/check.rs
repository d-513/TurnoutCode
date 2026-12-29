//! The repo's check (`.turnout.toml` `check_cmd`), run by the node after an agent's turn in the
//! branch's folder: agents say "all tests pass" too easily for their word to count. Not while
//! another chat works in that folder; then once, after the last one, and the result goes into
//! every chat that waited for it. New work there stops a check that is still running.

use super::{Runner, acp::SessionEmitter, git, workspace};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use turnout_protocol::{
    events::LivePart,
    ids::{BlockId, ProjectId},
    model::{CheckState, SessionPayload},
    rpc::DaemonEvent,
};

/// How long a check may take.
pub const TIMEOUT: Duration = Duration::from_secs(600);
/// What is kept of its output: the end, which says how it went.
pub const OUTPUT_MAX: usize = 64 * 1024;
/// What is shown live while it runs. A check that prints more is seen in full only at the end.
const LIVE_MAX: usize = 256 * 1024;
/// Live output goes out in pieces at most this often.
const LIVE_EVERY: Duration = Duration::from_millis(250);

const RUNNING: &str = "check-running:";
const CHECKED: &str = "checked:";

#[derive(Clone, Copy)]
pub struct Limits {
    pub timeout: Duration,
    pub output: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            timeout: TIMEOUT,
            output: OUTPUT_MAX,
        }
    }
}

/// How a run went.
#[derive(Debug)]
pub struct Ran {
    pub state: CheckState,
    pub exit_code: Option<i32>,
    pub output: String,
    pub duration: Duration,
}

/// Run `cmd` via `sh -c` in `dir`, its own process group, stdout and stderr in one. `live` gets
/// what it prints as it comes, without terminal colours. Whatever it started is killed when it
/// ends, times out or `cancel` fires.
pub async fn run(
    dir: &Path,
    cmd: &str,
    env: &[(String, String)],
    limits: Limits,
    cancel: &CancellationToken,
    live: Option<mpsc::UnboundedSender<String>>,
) -> Ran {
    let started = Instant::now();
    let argv = ["sh", "-c", "exec 2>&1; eval \"$0\"", cmd].map(String::from);
    let mut c = super::procs::command(argv.to_vec(), dir, env);
    c.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let failed = |output: String| Ran {
        state: CheckState::Failed,
        exit_code: None,
        output,
        duration: started.elapsed(),
    };
    let mut child = match c.spawn() {
        Ok(c) => c,
        Err(e) => return failed(format!("Could not start it: {e}")),
    };
    let group = child.id().map(|id| id as i32);
    let tail = Arc::new(Mutex::new(Tail::new(limits.output)));
    let reader = {
        let (mut out, tail) = (child.stdout.take(), tail.clone());
        tokio::spawn(async move {
            let Some(out) = out.as_mut() else { return };
            let (mut buf, mut plain, mut sent) = (vec![0u8; 8192], Plain::default(), 0);
            while let Ok(n @ 1..) = out.read(&mut buf).await {
                let text = plain.push(&buf[..n]);
                tail.lock().unwrap().push(&text);
                if let Some(tx) = &live
                    && sent < LIVE_MAX
                    && !text.is_empty()
                {
                    sent += text.len();
                    let _ = tx.send(text);
                }
            }
        })
    };
    let (state, exit_code) = tokio::select! {
        s = child.wait() => match s {
            Ok(s) if s.success() => (CheckState::Passed, s.code()),
            Ok(s) => (CheckState::Failed, s.code()),
            Err(e) => {
                tail.lock().unwrap().push(&format!("\n{e}"));
                (CheckState::Failed, None)
            }
        },
        () = tokio::time::sleep(limits.timeout) => (CheckState::TimedOut, None),
        () = cancel.cancelled() => (CheckState::Stopped, None),
    };
    // Also what it left running in the background, which would hold the folder and its ports.
    if let Some(g) = group {
        // SAFETY: plain syscall; the group is ours (`procs::command`).
        unsafe { libc::killpg(g, libc::SIGKILL) };
    }
    let _ = child.wait().await;
    // A process that left the group can keep the pipe open: don't wait for it.
    if tokio::time::timeout(Duration::from_secs(2), reader)
        .await
        .is_err()
    {
        tracing::debug!(cmd, "check output still open after it ended");
    }
    let output = tail.lock().unwrap().text();
    Ran {
        state,
        exit_code,
        output,
        duration: started.elapsed(),
    }
}

/// The last `max` bytes of a text that grows.
struct Tail {
    max: usize,
    text: String,
    cut: bool,
}

impl Tail {
    fn new(max: usize) -> Self {
        Self {
            max,
            text: String::new(),
            cut: false,
        }
    }

    fn push(&mut self, s: &str) {
        self.text.push_str(s);
        if self.text.len() > 2 * self.max {
            self.keep_end();
        }
    }

    fn keep_end(&mut self) {
        if self.text.len() <= self.max {
            return;
        }
        let mut at = self.text.len() - self.max;
        while !self.text.is_char_boundary(at) {
            at += 1;
        }
        // From the start of a line, if there is one near.
        if let Some(nl) = self.text[at..].find('\n').filter(|n| *n < 200) {
            at += nl + 1;
        }
        self.text.drain(..at);
        self.cut = true;
    }

    fn text(&mut self) -> String {
        self.keep_end();
        let text = self.text.trim_end();
        match self.cut {
            true => format!("[…]\n{text}"),
            false => text.to_owned(),
        }
    }
}

/// Output as text: terminal escapes (colours, cursor) removed, `\r\n` and lone `\r` made `\n`.
/// Escapes and characters may be split between reads.
#[derive(Default)]
struct Plain {
    state: Esc,
    cr: bool,
    partial: Vec<u8>,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Esc {
    #[default]
    No,
    Start,
    /// `ESC [` … final byte.
    Csi,
    /// `ESC ]` … BEL or `ESC \`.
    Osc,
    OscEnd,
    /// `ESC (` and the like take one more character.
    One,
}

impl Plain {
    fn push(&mut self, bytes: &[u8]) -> String {
        self.partial.extend_from_slice(bytes);
        let valid = match std::str::from_utf8(&self.partial) {
            Ok(_) => self.partial.len(),
            Err(e) if e.error_len().is_none() => e.valid_up_to(),
            Err(_) => {
                // Not UTF-8 at all: take it as it is.
                let s = String::from_utf8_lossy(&self.partial).into_owned();
                self.partial.clear();
                return self.strip(&s);
            }
        };
        let rest = self.partial.split_off(valid);
        let s = String::from_utf8(std::mem::replace(&mut self.partial, rest)).unwrap_or_default();
        self.strip(&s)
    }

    fn strip(&mut self, s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for c in s.chars() {
            self.state = match (self.state, c) {
                (Esc::No, '\x1b') => Esc::Start,
                (Esc::No, '\r') => {
                    out.push('\n');
                    self.cr = true;
                    continue;
                }
                (Esc::No, '\n') if self.cr => Esc::No,
                (Esc::No, c) => {
                    out.push(c);
                    Esc::No
                }
                (Esc::Start, '[') => Esc::Csi,
                (Esc::Start, ']') => Esc::Osc,
                (Esc::Start, '(' | ')' | '*' | '+') => Esc::One,
                (Esc::Start | Esc::One, _) => Esc::No,
                (Esc::Csi, '\x40'..='\x7e') => Esc::No,
                (Esc::Csi, _) => Esc::Csi,
                (Esc::Osc, '\x07') => Esc::No,
                (Esc::Osc, '\x1b') => Esc::OscEnd,
                (Esc::Osc, _) => Esc::Osc,
                (Esc::OscEnd, _) => Esc::No,
            };
            self.cr = false;
        }
        out
    }
}

/// Branches whose check is due or running.
#[derive(Default)]
pub(super) struct Checks(Mutex<HashMap<(ProjectId, String), Due>>);

#[derive(Default)]
struct Due {
    /// Chats whose turn ended there since the last check.
    chats: Vec<BlockId>,
    running: Option<Running>,
}

struct Running {
    id: String,
    chats: Vec<BlockId>,
    cancel: CancellationToken,
}

/// What a restarted node has to tell about a check it was running.
#[derive(serde::Serialize, serde::Deserialize)]
struct Interrupted {
    block_id: BlockId,
    payload: SessionPayload,
}

impl Runner {
    /// A turn ended normally: the chat wants to know whether its branch passes.
    pub(super) fn want_check(&self, id: BlockId) {
        let Some(b) = self.block(id) else { return };
        let mut all = self.checks.0.lock().unwrap();
        let due = all.entry((b.project.id, b.branch)).or_default();
        if !due.chats.contains(&id) {
            due.chats.push(id);
        }
    }

    /// Start the checks that nobody is in the way of any more. `ended`: a chat whose turn just
    /// ended and that has nothing else to do.
    pub(super) fn start_checks(self: &Arc<Self>, ended: Option<BlockId>) {
        let due: Vec<(ProjectId, String)> = {
            let all = self.checks.0.lock().unwrap();
            all.iter()
                .filter(|(_, d)| !d.chats.is_empty() && d.running.is_none())
                .map(|(k, _)| k.clone())
                .collect()
        };
        for (project, branch) in due {
            let busy = self.blocks_on(project, &branch).iter().any(|b| {
                Some(*b) != ended
                    && (self.acp.is_busy(*b) || self.setups.lock().unwrap().contains_key(b))
            }) || self.is_open(project, &branch);
            if busy {
                continue; // the last one to finish starts it
            }
            let run = {
                let mut all = self.checks.0.lock().unwrap();
                let Some(due) = all.get_mut(&(project, branch.clone())) else {
                    continue;
                };
                if due.running.is_some() || due.chats.is_empty() {
                    continue;
                }
                let run = Running {
                    id: format!("check-{}", uuid::Uuid::now_v7()),
                    chats: std::mem::take(&mut due.chats),
                    cancel: CancellationToken::new(),
                };
                let ours = (run.id.clone(), run.chats.clone(), run.cancel.clone());
                due.running = Some(run);
                ours
            };
            let this = self.clone();
            tokio::spawn(async move {
                let (id, chats, cancel) = run;
                if let Err(e) = this.check(project, &branch, &id, &chats, &cancel).await {
                    tracing::warn!(%branch, error = %e, "the check could not run");
                }
                {
                    let mut all = this.checks.0.lock().unwrap();
                    if let Some(due) = all.get_mut(&(project, branch.clone()))
                        && due.running.as_ref().is_some_and(|r| r.id == id)
                    {
                        due.running = None;
                    }
                }
                this.start_checks(None);
            });
        }
    }

    /// Stop a check running on `branch`. `again`: there will be new work, whose end checks for
    /// the chats this one was for too.
    pub(super) fn stop_check(&self, project: ProjectId, branch: &str, again: bool) {
        let mut all = self.checks.0.lock().unwrap();
        let Some(due) = all.get_mut(&(project, branch.to_owned())) else {
            return;
        };
        if let Some(r) = due.running.take() {
            r.cancel.cancel();
            if again {
                for c in r.chats {
                    if !due.chats.contains(&c) {
                        due.chats.push(c);
                    }
                }
            }
        }
        if !again {
            due.chats.clear();
        }
    }

    /// Checks that were running when the node stopped are reported as stopped.
    pub(super) async fn report_interrupted_checks(&self) -> anyhow::Result<()> {
        for (_, json) in self.cache.meta_like(RUNNING).await? {
            let Ok(Interrupted {
                block_id,
                mut payload,
            }) = serde_json::from_str(&json)
            else {
                continue;
            };
            if let SessionPayload::Check { state, .. } = &mut payload {
                *state = CheckState::Stopped;
            }
            SessionEmitter::new(block_id, self.link.clone(), self.cache.clone())
                .await?
                .emit(payload)
                .await;
        }
        self.cache.meta_delete_like(RUNNING).await
    }

    /// The Hub moves tasks on after a check, so it hears when there is none.
    async fn skipped(&self, chats: &[BlockId], passed: bool) -> anyhow::Result<()> {
        for c in chats {
            self.link
                .emit(DaemonEvent::CheckSkipped {
                    block_id: *c,
                    passed,
                })
                .await;
        }
        Ok(())
    }

    async fn check(
        &self,
        project: ProjectId,
        branch: &str,
        id: &str,
        chats: &[BlockId],
        cancel: &CancellationToken,
    ) -> anyhow::Result<()> {
        let ws = match chats.iter().find_map(|c| self.block(*c)) {
            Some(b) if b.branch == branch => Some(b.workspace),
            _ => self.workspaces.get(project, branch).await?,
        };
        let Some(ws) = ws else {
            return self.skipped(chats, false).await;
        };
        // A broken file is reported when the agent starts.
        let Ok(cfg) = workspace::load_repo_config(&ws.path).await else {
            return self.skipped(chats, false).await;
        };
        let Some(command) = cfg.check_cmd.filter(|c| !c.trim().is_empty()) else {
            return self.skipped(chats, false).await;
        };
        let commit = git::head_commit(&ws.path).await.unwrap_or_default();
        let seq = match self.cas.sync_now(project, branch, &ws.path).await {
            Ok(out) => Some(out.seq()),
            Err(e) => {
                tracing::debug!(%branch, error = %e, "no snapshot before the check");
                None
            }
        };
        let dirty = !git::is_clean(&ws.path).await.unwrap_or(true);
        let snapshot = seq.filter(|_| dirty);
        // It passed, and nothing changed since (the agent only answered a question). Not after
        // a failure: what the agent did about it may be outside of Git, like installing a tool.
        let checked = format!("{CHECKED}{project}:{branch}");
        let this_time = format!("{command}\n{commit}\n{seq:?}\n{dirty}");
        if seq.is_some() && self.cache.meta_get(&checked).await?.as_deref() == Some(&this_time) {
            return self.skipped(chats, true).await;
        }

        let mut told = Vec::new();
        for c in chats {
            told.push(SessionEmitter::new(*c, self.link.clone(), self.cache.clone()).await?);
        }
        let payload =
            |state, exit_code, duration: Duration, output: String| SessionPayload::Check {
                check_id: id.to_owned(),
                command: command.clone(),
                state,
                exit_code,
                duration_ms: duration.as_millis() as i64,
                output,
                commit: commit.clone(),
                snapshot,
            };
        let begun = payload(CheckState::Running, None, Duration::ZERO, String::new());
        for (c, em) in chats.iter().zip(&told) {
            let key = format!("{RUNNING}{id}:{c}");
            let note = Interrupted {
                block_id: *c,
                payload: begun.clone(),
            };
            self.cache
                .meta_set(&key, &serde_json::to_string(&note)?)
                .await?;
            em.emit(begun.clone()).await;
        }

        let (tx, rx) = mpsc::unbounded_channel();
        let live = tokio::spawn(stream_live(told.clone(), id.to_owned(), rx));
        // The ports of the chat it checks for (of the first, when several waited).
        let mut env = self.nix.vars(&ws.path);
        env.extend(ws.env());
        if let Some(c) = chats.first() {
            env.extend(self.ports.env(*c));
        }
        let ran = run(
            &ws.path,
            &command,
            &env,
            Limits::default(),
            cancel,
            Some(tx),
        )
        .await;
        let _ = live.await;
        tracing::info!(%branch, command, state = %ran.state, "check ended");

        let ended = payload(ran.state, ran.exit_code, ran.duration, ran.output);
        for em in &told {
            em.emit(ended.clone()).await;
        }
        self.cache
            .meta_delete_like(&format!("{RUNNING}{id}:"))
            .await?;
        match ran.state {
            CheckState::Passed => self.cache.meta_set(&checked, &this_time).await?,
            _ => self.cache.meta_delete(&checked).await?,
        }
        Ok(())
    }
}

/// Pass on what a check prints to its chats, a piece every [`LIVE_EVERY`].
async fn stream_live(to: Vec<SessionEmitter>, id: String, mut rx: mpsc::UnboundedReceiver<String>) {
    let mut at = 0u32;
    while let Some(first) = rx.recv().await {
        let mut text = first;
        let until = tokio::time::Instant::now() + LIVE_EVERY;
        let mut open = true;
        while open {
            tokio::select! {
                more = rx.recv() => match more {
                    Some(t) => text.push_str(&t),
                    None => open = false,
                },
                () = tokio::time::sleep_until(until) => break,
            }
        }
        let len = turnout_protocol::events::utf16_len(&text);
        for em in &to {
            em.live(id.clone(), LivePart::Check, at, text.clone()).await;
        }
        at += len;
        if !open {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn go(cmd: &str, limits: Limits) -> (Ran, String) {
        let dir = tempfile::tempdir().unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let env = [("TURNOUT_PORT_RANGE_START".to_owned(), "10300".to_owned())];
        let ran = run(
            dir.path(),
            cmd,
            &env,
            limits,
            &CancellationToken::new(),
            Some(tx),
        )
        .await;
        let mut live = String::new();
        while let Ok(t) = rx.try_recv() {
            live.push_str(&t);
        }
        (ran, live)
    }

    #[tokio::test]
    async fn passes_and_fails_with_its_output() {
        let (ran, live) = go(
            "echo port $TURNOUT_PORT_RANGE_START; echo oops >&2",
            Limits::default(),
        )
        .await;
        assert_eq!(ran.state, CheckState::Passed);
        assert_eq!(ran.exit_code, Some(0));
        assert_eq!(ran.output, "port 10300\noops");
        assert_eq!(live, "port 10300\noops\n");

        let (ran, _) = go(
            "printf '\\033[31mred\\033[0m\\r\\nok\\n'; exit 3",
            Limits::default(),
        )
        .await;
        assert_eq!(ran.state, CheckState::Failed);
        assert_eq!(ran.exit_code, Some(3));
        assert_eq!(ran.output, "red\nok");
    }

    #[tokio::test]
    async fn turnouts_own_variables_stay_out() {
        // SAFETY: tests in this binary don't read this variable.
        unsafe { std::env::set_var("TURNOUT_CHECK_SECRET", "x") };
        let (ran, _) = go("echo \"[$TURNOUT_CHECK_SECRET]\"", Limits::default()).await;
        assert_eq!(ran.output, "[]");
    }

    #[tokio::test]
    async fn a_check_that_takes_too_long_is_killed_with_what_it_started() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("pid");
        let cmd = format!(
            "sleep 30 & echo $! > {}; echo started; wait",
            pidfile.display()
        );
        let limits = Limits {
            timeout: Duration::from_millis(500),
            ..Limits::default()
        };
        let t = Instant::now();
        let (ran, _) = go(&cmd, limits).await;
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
        assert_eq!(ran.state, CheckState::TimedOut);
        assert_eq!(ran.exit_code, None);
        assert_eq!(ran.output, "started");
        let pid = std::fs::read_to_string(&pidfile).unwrap();
        let alive = || {
            std::process::Command::new("kill")
                .args(["-0", pid.trim()])
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        };
        // Killed is not gone yet: the orphan is reaped by whoever adopted it, a moment later.
        let until = Instant::now() + Duration::from_secs(3);
        while alive() && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!alive(), "the background sleep was left running");
    }

    #[tokio::test]
    async fn stopping_it_kills_it() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            stop.cancel();
        });
        let ran = run(
            dir.path(),
            "sleep 30",
            &[],
            Limits::default(),
            &cancel,
            None,
        )
        .await;
        assert_eq!(ran.state, CheckState::Stopped);
        assert!(ran.duration < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn only_the_end_of_a_long_output_is_kept() {
        let limits = Limits {
            output: 1000,
            ..Limits::default()
        };
        let (ran, live) = go("seq 1 20000", limits).await;
        assert_eq!(ran.state, CheckState::Passed);
        assert!(ran.output.len() <= 1000 + 10, "{}", ran.output.len());
        assert!(ran.output.starts_with("[…]\n") && ran.output.ends_with("\n20000"));
        assert!(live.starts_with("1\n2\n") && live.ends_with("20000\n"));
    }

    #[test]
    fn escapes_and_characters_split_between_reads() {
        let mut p = Plain::default();
        let mut out = p.push(b"a\x1b[3");
        out += &p.push(b"1mb\x1b]0;title\x07c\xc3");
        out += &p.push(b"\xa4\x1b(Bd\r");
        out += &p.push(b"\ne\rf");
        assert_eq!(out, "abcäd\ne\nf");
    }
}
