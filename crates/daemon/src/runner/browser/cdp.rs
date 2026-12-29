//! A thin Chrome DevTools Protocol client over `--remote-debugging-pipe`: Chrome reads commands
//! from fd 3 and writes answers and events to fd 4, each message JSON ended by a NUL byte. No TCP
//! port, so no other process on this computer can drive the browser.
//!
//! Requests carry an id; answers resolve the waiting call. Everything else is an event, sent to
//! every subscriber. Pages are reached through flat sessions (`Target.attachToTarget` with
//! `flatten: true`): a call names its `sessionId`, and so do the events of that page.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

/// How long a call may take before it counts as failed.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// A message from the browser that answers nothing.
#[derive(Clone, Debug)]
pub struct Event {
    pub method: String,
    pub params: Value,
    /// The page session it belongs to; `None` = the browser itself.
    pub session: Option<String>,
}

type Answer = Result<Value, String>;
/// `None` once the pipe closed: nothing will be answered any more.
type Pending = Arc<Mutex<Option<HashMap<u64, (Option<String>, oneshot::Sender<Answer>)>>>>;

#[derive(Clone)]
pub struct Cdp {
    inner: Arc<Inner>,
}

struct Inner {
    out: mpsc::UnboundedSender<Vec<u8>>,
    pending: Pending,
    next: AtomicU64,
    events: broadcast::Sender<Event>,
    closed: CancellationToken,
}

impl Cdp {
    /// Talk to a browser through these two ends of its pipe.
    pub fn new(
        reader: impl AsyncRead + Unpin + Send + 'static,
        mut writer: impl AsyncWrite + Unpin + Send + 'static,
    ) -> Self {
        let (out, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let pending: Pending = Arc::new(Mutex::new(Some(HashMap::new())));
        let (events, _) = broadcast::channel(1024);
        let closed = CancellationToken::new();
        tokio::spawn(async move {
            while let Some(mut msg) = rx.recv().await {
                msg.push(0);
                if writer.write_all(&msg).await.is_err() || writer.flush().await.is_err() {
                    break;
                }
            }
        });
        let (p, ev, done) = (pending.clone(), events.clone(), closed.clone());
        tokio::spawn(async move {
            let mut reader = BufReader::with_capacity(1 << 16, reader);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(0, &mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                if buf.last() == Some(&0) {
                    buf.pop();
                }
                let Ok(msg) = serde_json::from_slice::<Value>(&buf) else {
                    continue;
                };
                dispatch(msg, &p, &ev);
            }
            // Dropping the senders fails every call still waiting.
            p.lock().unwrap().take();
            done.cancel();
        });
        Self {
            inner: Arc::new(Inner {
                out,
                pending,
                next: AtomicU64::new(1),
                events,
                closed,
            }),
        }
    }

    /// Start `cmd` with the pipe on fds 3 and 4.
    pub fn spawn(
        mut cmd: tokio::process::Command,
    ) -> anyhow::Result<(Self, tokio::process::Child)> {
        let (to_read, to_write) = pipe()?;
        let (from_read, from_write) = pipe()?;
        let (a, b) = (to_read.as_raw_fd(), from_write.as_raw_fd());
        // SAFETY: only async-signal-safe calls between fork and exec. Both ends are first moved
        // above 4, so neither `dup2` overwrites the other.
        unsafe {
            cmd.pre_exec(move || {
                let a2 = libc::fcntl(a, libc::F_DUPFD, 10);
                let b2 = libc::fcntl(b, libc::F_DUPFD, 10);
                if a2 < 0 || b2 < 0 || libc::dup2(a2, 3) < 0 || libc::dup2(b2, 4) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                libc::close(a2);
                libc::close(b2);
                Ok(())
            });
        }
        let child = cmd.spawn()?;
        drop((to_read, from_write));
        let w = tokio::net::unix::pipe::Sender::from_owned_fd(to_write)?;
        let r = tokio::net::unix::pipe::Receiver::from_owned_fd(from_read)?;
        Ok((Self::new(r, w), child))
    }

    /// Send a command and wait for its answer. `session`: a page's, else the browser's.
    pub async fn call(
        &self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> anyhow::Result<Value> {
        let id = self.inner.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        match self.inner.pending.lock().unwrap().as_mut() {
            Some(p) => p.insert(id, (session.map(str::to_owned), tx)),
            None => anyhow::bail!("the browser has closed"),
        };
        let mut msg = json!({"id": id, "method": method, "params": params});
        if let Some(s) = session {
            msg["sessionId"] = s.into();
        }
        let sent = self.inner.out.send(serde_json::to_vec(&msg)?).is_ok();
        let answer = tokio::time::timeout(CALL_TIMEOUT, rx);
        let answer = if sent {
            answer.await
        } else {
            Ok(Err(closed()))
        };
        if let Some(p) = self.inner.pending.lock().unwrap().as_mut() {
            p.remove(&id);
        }
        match answer {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(e))) => anyhow::bail!("{method}: {e}"),
            Ok(Err(_)) => anyhow::bail!("the browser has closed"),
            Err(_) => anyhow::bail!("{method}: the browser did not answer within 30 seconds"),
        }
    }

    /// Everything the browser says from now on.
    pub fn events(&self) -> broadcast::Receiver<Event> {
        self.inner.events.subscribe()
    }

    /// Cancelled once the pipe closed (the browser exited or crashed).
    pub fn closed(&self) -> CancellationToken {
        self.inner.closed.clone()
    }
}

/// What a call gets when its answer can never come.
fn closed() -> oneshot::error::RecvError {
    let (tx, rx) = oneshot::channel::<Answer>();
    drop(tx);
    futures::executor::block_on(rx).unwrap_err()
}

fn dispatch(msg: Value, pending: &Pending, events: &broadcast::Sender<Event>) {
    if let Some(id) = msg["id"].as_u64() {
        let answer = match msg.get("error") {
            Some(e) => Err(e["message"].as_str().unwrap_or("failed").to_owned()),
            None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
        };
        let tx = pending
            .lock()
            .unwrap()
            .as_mut()
            .and_then(|p| p.remove(&id))
            .map(|(_, tx)| tx);
        if let Some(tx) = tx {
            let _ = tx.send(answer);
        }
        return;
    }
    let Some(method) = msg["method"].as_str() else {
        return;
    };
    if method == "Target.detachedFromTarget"
        && let Some(detached) = msg["params"]["sessionId"].as_str()
    {
        let mut stale = Vec::new();
        if let Some(p) = pending.lock().unwrap().as_mut() {
            let ids: Vec<u64> = p
                .iter()
                .filter_map(|(&id, (s, _))| (s.as_deref() == Some(detached)).then_some(id))
                .collect();
            for id in ids {
                if let Some((_, tx)) = p.remove(&id) {
                    stale.push(tx);
                }
            }
        }
        for tx in stale {
            let _ = tx.send(Err("session detached".to_owned()));
        }
    }
    let _ = events.send(Event {
        method: method.to_owned(),
        params: msg.get("params").cloned().unwrap_or(Value::Null),
        session: msg["sessionId"].as_str().map(str::to_owned),
    });
}

/// Both ends close on exec, so other children don't keep the browser's pipe open.
fn pipe() -> std::io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    #[cfg(target_os = "linux")]
    // SAFETY: `fds` has room for the two descriptors.
    let r = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
    #[cfg(not(target_os = "linux"))]
    // SAFETY: as above; FD_CLOEXEC is set right after.
    let r = unsafe {
        let r = libc::pipe(fds.as_mut_ptr());
        if r == 0 {
            libc::fcntl(fds[0], libc::F_SETFD, libc::FD_CLOEXEC);
            libc::fcntl(fds[1], libc::F_SETFD, libc::FD_CLOEXEC);
        }
        r
    };
    if r != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: both were just created and belong to nobody else.
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    /// A browser that answers every call with its method and params, says an event first, and
    /// fails `Boom`.
    fn fake() -> Cdp {
        let (ours, theirs) = duplex(1 << 16);
        let (r, w) = tokio::io::split(ours);
        let cdp = Cdp::new(r, w);
        tokio::spawn(async move {
            let (r, mut w) = tokio::io::split(theirs);
            let mut r = BufReader::new(r);
            let mut buf = Vec::new();
            while r.read_until(0, &mut buf).await.unwrap_or(0) > 0 {
                buf.pop();
                let m: Value = serde_json::from_slice(&buf).unwrap();
                buf.clear();
                let ev = json!({"method": "Page.loadEventFired", "params": {}, "sessionId": m["sessionId"]});
                let answer = match m["method"].as_str() {
                    Some("Boom") => {
                        json!({"id": m["id"], "error": {"code": -32000, "message": "no such thing"}})
                    }
                    Some("Quit") => return,
                    _ => {
                        json!({"id": m["id"], "result": {"method": m["method"], "params": m["params"]}})
                    }
                };
                for v in [ev, answer] {
                    let mut b = serde_json::to_vec(&v).unwrap();
                    b.push(0);
                    w.write_all(&b).await.unwrap();
                }
            }
        });
        cdp
    }

    #[tokio::test]
    async fn calls_are_answered_by_id_and_events_go_to_subscribers() {
        let cdp = fake();
        let mut events = cdp.events();
        let (a, b) = tokio::join!(
            cdp.call("Page.navigate", json!({"url": "http://x"}), Some("S1")),
            cdp.call("Target.getTargets", json!({}), None),
        );
        assert_eq!(a.unwrap()["params"]["url"], "http://x");
        assert_eq!(b.unwrap()["method"], "Target.getTargets");
        let e = events.recv().await.unwrap();
        assert_eq!(e.method, "Page.loadEventFired");
        let sessions = [e.session, events.recv().await.unwrap().session];
        assert!(sessions.contains(&Some("S1".into())) && sessions.contains(&None));
        let err = cdp.call("Boom", json!({}), None).await.unwrap_err();
        assert_eq!(err.to_string(), "Boom: no such thing");
    }

    #[tokio::test]
    async fn a_closed_pipe_fails_what_waits_and_what_comes() {
        let cdp = fake();
        let closed = cdp.closed();
        let err = cdp.call("Quit", json!({}), None).await.unwrap_err();
        assert_eq!(err.to_string(), "the browser has closed");
        closed.cancelled().await;
        assert!(cdp.call("Page.enable", json!({}), None).await.is_err());
    }

    #[tokio::test]
    async fn spawned_child_gets_the_pipe_on_3_and_4() {
        // `cat` copies what it reads on 3 to 4: every call comes back as an "answer" to itself.
        let mut cmd = tokio::process::Command::new("sh");
        cmd.args(["-c", "exec cat <&3 >&4"]).kill_on_drop(true);
        let (cdp, _child) = Cdp::spawn(cmd).unwrap();
        // The echo has `id` and no `result`, so it resolves to null.
        let v = cdp
            .call("Browser.getVersion", json!({}), None)
            .await
            .unwrap();
        assert_eq!(v, Value::Null);
    }
}
