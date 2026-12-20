//! `portable-pty` sessions with a byte ring buffer (default 64KB, `TURNOUT_PTY_RING_BYTES`),
//! bridged to hub-opened `StreamHeader::Pty` streams. OWNER: W4.
//!
//! On attach, the ring buffer is replayed first, then live output is streamed. Snapshot +
//! subscribe happen under the same lock the reader thread uses to append, so no bytes are
//! lost or duplicated between replay and live output. Sessions outlive attachments (a
//! dropped browser tab can re-attach and get the scrollback back).

use bytes::Bytes;
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::broadcast;
use turnout_protocol::ids::BlockId;

/// Fixed-capacity byte ring: keeps the most recent `cap` bytes.
#[derive(Debug, Clone)]
pub struct RingBuffer {
    buf: VecDeque<u8>,
    cap: usize,
    total: u64,
}

impl RingBuffer {
    pub fn new(cap: usize) -> Self {
        Self {
            buf: VecDeque::with_capacity(cap.min(1 << 20)),
            cap: cap.max(1),
            total: 0,
        }
    }
    pub fn push(&mut self, data: &[u8]) {
        self.total += data.len() as u64;
        let data = if data.len() > self.cap {
            &data[data.len() - self.cap..]
        } else {
            data
        };
        let overflow = (self.buf.len() + data.len()).saturating_sub(self.cap);
        self.buf.drain(..overflow);
        self.buf.extend(data);
    }
    /// Current contents, oldest first.
    pub fn snapshot(&self) -> Vec<u8> {
        let (a, b) = self.buf.as_slices();
        [a, b].concat()
    }
    pub fn len(&self) -> usize {
        self.buf.len()
    }
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }
    pub fn capacity(&self) -> usize {
        self.cap
    }
    /// Total bytes ever pushed.
    pub fn total_written(&self) -> u64 {
        self.total
    }
}

struct Shared {
    ring: RingBuffer,
    /// `None` once the child exited (no more output).
    tx: Option<broadcast::Sender<Bytes>>,
}

/// Output source a client attaches to.
pub struct Attachment {
    pub replay: Vec<u8>,
    /// `None` if the process already exited.
    pub live: Option<broadcast::Receiver<Bytes>>,
}

/// Output fan-out with replay (independent of the PTY so it can be unit tested).
#[derive(Clone)]
pub struct OutputLog {
    shared: Arc<Mutex<Shared>>,
}

impl OutputLog {
    pub fn new(ring_bytes: usize) -> Self {
        let (tx, _) = broadcast::channel(1024);
        Self {
            shared: Arc::new(Mutex::new(Shared {
                ring: RingBuffer::new(ring_bytes),
                tx: Some(tx),
            })),
        }
    }
    pub fn push(&self, data: &[u8]) {
        let mut s = self.shared.lock().unwrap();
        s.ring.push(data);
        if let Some(tx) = &s.tx {
            let _ = tx.send(Bytes::copy_from_slice(data));
        }
    }
    pub fn close(&self) {
        self.shared.lock().unwrap().tx = None;
    }
    pub fn attach(&self) -> Attachment {
        let s = self.shared.lock().unwrap();
        Attachment {
            replay: s.ring.snapshot(),
            live: s.tx.as_ref().map(|t| t.subscribe()),
        }
    }
    pub fn is_closed(&self) -> bool {
        self.shared.lock().unwrap().tx.is_none()
    }
}

pub struct PtySession {
    master: Mutex<Box<dyn MasterPty + Send>>,
    input: std::sync::mpsc::Sender<Vec<u8>>,
    child: Mutex<Box<dyn portable_pty::Child + Send + Sync>>,
    output: OutputLog,
}

impl PtySession {
    /// Spawn `cmd` (default: the user's shell) in a new PTY.
    pub fn spawn(
        cwd: &Path,
        env: &[(String, String)],
        cmd: Option<&[String]>,
        cols: u16,
        rows: u16,
        ring_bytes: usize,
    ) -> anyhow::Result<Arc<Self>> {
        let pair = native_pty_system().openpty(PtySize {
            rows: rows.max(1),
            cols: cols.max(1),
            pixel_width: 0,
            pixel_height: 0,
        })?;
        let (argv, shell) = match cmd {
            Some(argv @ [_, ..]) => (argv.to_vec(), None),
            _ => {
                // From the user database, not our `$SHELL`: `nix develop` points that at a bash
                // without line editing.
                let mut b = CommandBuilder::new_default_prog();
                b.env_remove("SHELL");
                let shell = b.get_shell();
                (vec![shell.clone()], Some(shell))
            }
        };
        // A process of the chat (`procs.rs`); `portable-pty` gives it a session of its own.
        let argv = super::procs::launch(argv, cwd, env);
        let mut builder = CommandBuilder::new(&argv[0]);
        builder.args(&argv[1..]);
        if let Some(shell) = shell {
            builder.env("SHELL", shell);
        }
        builder.cwd(cwd);
        builder.env("TERM", "xterm-256color");
        for k in crate::child_env::chat_private_names() {
            builder.env_remove(k);
        }
        for (k, v) in env {
            builder.env(k, v);
        }
        let child = pair.slave.spawn_command(builder)?;
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader()?;
        let mut writer = pair.master.take_writer()?;
        let output = OutputLog::new(ring_bytes);

        let out = output.clone();
        std::thread::Builder::new()
            .name("turnout-pty-read".into())
            .spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => out.push(&buf[..n]),
                    }
                }
                out.close();
            })?;

        let (input, input_rx) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::Builder::new()
            .name("turnout-pty-write".into())
            .spawn(move || {
                while let Ok(data) = input_rx.recv() {
                    if writer
                        .write_all(&data)
                        .and_then(|_| writer.flush())
                        .is_err()
                    {
                        break;
                    }
                }
            })?;

        Ok(Arc::new(Self {
            master: Mutex::new(pair.master),
            input,
            child: Mutex::new(child),
            output,
        }))
    }

    pub fn write(&self, data: &[u8]) -> anyhow::Result<()> {
        self.input
            .send(data.to_vec())
            .map_err(|_| anyhow::anyhow!("pty input closed"))
    }

    pub fn resize(&self, cols: u16, rows: u16) -> anyhow::Result<()> {
        self.master.lock().unwrap().resize(PtySize {
            rows: rows.max(1),
            cols: cols.max(1),
            pixel_width: 0,
            pixel_height: 0,
        })
    }

    pub fn attach(&self) -> Attachment {
        self.output.attach()
    }

    pub fn output(&self) -> &OutputLog {
        &self.output
    }

    pub fn is_alive(&self) -> bool {
        matches!(self.child.lock().unwrap().try_wait(), Ok(None))
    }

    /// The process in the terminal, which leads its own session and process group.
    pub fn pid(&self) -> Option<u32> {
        self.child.lock().unwrap().process_id()
    }

    pub fn kill(&self) {
        let _ = self.child.lock().unwrap().kill();
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Pump a client stream: replay, then live output -> `w`, and `r` -> PTY input.
/// Returns when the client disconnects or the process exits.
pub async fn bridge<R, W>(session: Arc<PtySession>, mut r: R, mut w: W) -> anyhow::Result<()>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    let Attachment { replay, live } = session.attach();
    if !replay.is_empty() {
        w.write_all(&replay).await?;
        w.flush().await?;
    }
    let Some(mut live) = live else {
        return Ok(());
    };
    let mut buf = vec![0u8; 8192];
    loop {
        tokio::select! {
            out = live.recv() => match out {
                Ok(bytes) => { w.write_all(&bytes).await?; w.flush().await?; }
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    tracing::debug!(skipped = n, "pty client lagged");
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            n = r.read(&mut buf) => match n? {
                0 => break,
                n => session.write(&buf[..n])?,
            },
        }
    }
    let _ = w.shutdown().await;
    Ok(())
}

/// All PTY sessions on this node keyed by `(block_id, session)`.
pub struct PtyManager {
    ring_bytes: usize,
    sessions: Mutex<HashMap<(BlockId, u32), Arc<PtySession>>>,
}

impl PtyManager {
    pub fn new(ring_bytes: usize) -> Self {
        Self {
            ring_bytes,
            sessions: Default::default(),
        }
    }

    /// Existing live session, or spawn a login shell in `cwd`.
    pub fn get_or_spawn(
        &self,
        block_id: BlockId,
        session: u32,
        cwd: &Path,
        env: &[(String, String)],
        cols: u16,
        rows: u16,
    ) -> anyhow::Result<Arc<PtySession>> {
        let mut map = self.sessions.lock().unwrap();
        if let Some(s) = map.get(&(block_id, session))
            && !s.output().is_closed()
        {
            let _ = s.resize(cols, rows);
            return Ok(s.clone());
        }
        let s = PtySession::spawn(cwd, env, None, cols, rows, self.ring_bytes)?;
        map.insert((block_id, session), s.clone());
        Ok(s)
    }

    pub fn get(&self, block_id: BlockId, session: u32) -> Option<Arc<PtySession>> {
        self.sessions
            .lock()
            .unwrap()
            .get(&(block_id, session))
            .cloned()
    }

    pub fn resize(
        &self,
        block_id: BlockId,
        session: u32,
        cols: u16,
        rows: u16,
    ) -> anyhow::Result<()> {
        self.get(block_id, session)
            .ok_or_else(|| anyhow::anyhow!("no pty session {block_id}/{session}"))?
            .resize(cols, rows)
    }

    /// Kill all PTYs of a block.
    pub fn close_block(&self, block_id: BlockId) {
        let mut map = self.sessions.lock().unwrap();
        map.retain(|(b, _), s| {
            if *b == block_id {
                s.kill();
                false
            } else {
                true
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn ring_wraps_around() {
        let mut r = RingBuffer::new(8);
        r.push(b"abc");
        assert_eq!(r.snapshot(), b"abc");
        r.push(b"defgh");
        assert_eq!(r.snapshot(), b"abcdefgh");
        r.push(b"ij");
        assert_eq!(r.snapshot(), b"cdefghij");
        r.push(b"0123456789XY");
        assert_eq!(r.snapshot(), b"456789XY");
        assert_eq!(r.len(), 8);
        assert_eq!(r.total_written(), 3 + 5 + 2 + 12);
        // Many small writes across the wrap point.
        for i in 0..100u8 {
            r.push(&[i]);
        }
        assert_eq!(r.snapshot(), (92u8..100).collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn output_log_replay_then_live() {
        let log = OutputLog::new(4);
        log.push(b"hello");
        let a = log.attach();
        assert_eq!(a.replay, b"ello");
        let mut live = a.live.unwrap();
        log.push(b"!");
        assert_eq!(&live.recv().await.unwrap()[..], b"!");
        log.close();
        assert!(log.attach().live.is_none());
        assert_eq!(log.attach().replay, b"llo!");
    }

    async fn read_until<R: AsyncRead + Unpin>(rx: &mut R, needle: &str) -> String {
        let mut acc = Vec::new();
        let mut buf = [0u8; 1024];
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let n = rx.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                acc.extend_from_slice(&buf[..n]);
                if String::from_utf8_lossy(&acc).contains(needle) {
                    break;
                }
            }
        })
        .await
        .expect("timed out waiting for pty output");
        String::from_utf8_lossy(&acc).into_owned()
    }

    #[tokio::test]
    async fn pty_echo_and_replay_on_reattach() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = PtyManager::new(64 * 1024);
        let b = BlockId::new();
        let env = vec![("TURNOUT_TEST_VAR".to_string(), "ok42".to_string())];
        let s = PtySession::spawn(
            dir.path(),
            &env,
            Some(&["/bin/sh".to_string()]),
            80,
            24,
            64 * 1024,
        )
        .unwrap();
        mgr.sessions.lock().unwrap().insert((b, 0), s.clone());

        // First client.
        let (client_a, daemon_a) = tokio::io::duplex(64 * 1024);
        let (da_r, da_w) = tokio::io::split(daemon_a);
        let t = tokio::spawn(bridge(s.clone(), da_r, da_w));
        let (mut ca_r, mut ca_w) = tokio::io::split(client_a);
        ca_w.write_all(b"echo marker-$TURNOUT_TEST_VAR\n")
            .await
            .unwrap();
        let out = read_until(&mut ca_r, "marker-ok42").await;
        assert!(out.contains("marker-ok42"));
        mgr.resize(b, 0, 120, 40).unwrap();
        drop(ca_w);
        drop(ca_r);
        let _ = tokio::time::timeout(Duration::from_secs(5), t).await;

        // Re-attach: scrollback replayed.
        assert!(s.is_alive());
        let (client_b, daemon_b) = tokio::io::duplex(64 * 1024);
        let (db_r, db_w) = tokio::io::split(daemon_b);
        tokio::spawn(bridge(s.clone(), db_r, db_w));
        let (mut cb_r, _cb_w) = tokio::io::split(client_b);
        let replay = read_until(&mut cb_r, "marker-ok42").await;
        assert!(replay.contains("marker-ok42"));

        mgr.close_block(b);
        assert!(mgr.get(b, 0).is_none());
    }
}
