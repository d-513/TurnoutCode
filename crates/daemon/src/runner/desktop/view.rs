//! RFB client-to-server filtering and high-throughput relay for the user's view of a chat's
//! screen (`docs/Computer_Use.md`).
//!
//! Performance optimizations:
//! - Downlink (`wayvnc` -> QUIC) uses a reusable 128 KiB buffer (`VNC_RELAY_BUF`, 16x larger than
//!   `tokio::io::copy`'s 8 KiB default) to drastically cut syscalls and let QUIC coalesce frames.
//! - Uplink (`Filter`) uses `bytes::BytesMut` + reusable output buffers (`feed_into`) so steady-state
//!   60–120Hz pointer/key traffic performs zero heap allocations per RFB message.
//! - Routes seamlessly to either Isolated Sway (`wayvnc`) or Host CUA (`rfb_server`).

#[cfg(target_os = "linux")]
use super::Desktops;
use bytes::{Buf, BytesMut};
#[cfg(target_os = "linux")]
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
#[cfg(target_os = "linux")]
use turnout_protocol::ids::BlockId;

/// Reusable downlink buffer size for `wayvnc` -> QUIC relay (128 KiB vs tokio's 8 KiB default).
#[cfg(target_os = "linux")]
const VNC_RELAY_BUF: usize = 128 * 1024;

#[cfg(target_os = "linux")]
impl Desktops {
    /// Serve one viewer until either side ends. Supports both Host CUA sessions (via the embedded
    /// Tight-JPEG RFB server) and Isolated Sway screens (via `wayvnc` + zero-alloc `Filter`).
    pub async fn view<W, R>(&self, chat: BlockId, mut send: W, mut recv: R) -> anyhow::Result<()>
    where
        W: AsyncWrite + Unpin + Send,
        R: AsyncRead + Unpin + Send,
    {
        if self.host.get(chat).is_some() {
            return self.host.view(chat, send, recv).await;
        }
        let Some(d) = self.get(chat) else {
            let _ = send.shutdown().await;
            anyhow::bail!("the chat has no screen");
        };
        let sock = d.ensure_vnc().await?;
        let vnc = tokio::net::UnixStream::connect(&sock).await?;
        let (mut vr, mut vw) = vnc.into_split();
        d.viewer(true);
        let _gone = Leaving(d.clone());
        let down = async {
            let mut buf = vec![0u8; VNC_RELAY_BUF];
            loop {
                let n = match vr.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                if send.write_all(&buf[..n]).await.is_err() {
                    break;
                }
            }
            let _ = send.shutdown().await;
        };
        let up = async {
            let mut filter = Filter::default();
            let mut in_buf = vec![0u8; 32 * 1024];
            let mut out_buf = Vec::with_capacity(32 * 1024);
            loop {
                let n = match recv.read(&mut in_buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                out_buf.clear();
                if let Err(e) = filter.feed_into(&in_buf[..n], d.is_taken(), &mut out_buf) {
                    tracing::debug!(error = %e, "viewer sent something else than RFB");
                    break;
                }
                if (filter.input_seen && d.is_taken()) || !out_buf.is_empty() {
                    d.touch();
                }
                if !out_buf.is_empty() && vw.write_all(&out_buf).await.is_err() {
                    break;
                }
            }
            let _ = vw.shutdown().await;
        };
        tokio::select! {
            () = down => {}
            () = up => {}
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
struct Leaving(std::sync::Arc<super::Desktop>);

#[cfg(target_os = "linux")]
impl Drop for Leaving {
    fn drop(&mut self) {
        self.0.viewer(false);
    }
}

/// Where in the client's side of RFB the stream is.
#[derive(Debug, Default, PartialEq)]
enum Stage {
    /// `RFB 003.008\n`.
    #[default]
    Version,
    /// The security type it picks (1 = None, the only one our wayvnc offers).
    Security,
    /// ClientInit: one byte.
    Init,
    Messages,
}

/// Reads client-to-server RFB and keeps what may pass, without per-message heap allocations.
#[derive(Debug, Default)]
pub struct Filter {
    stage: Stage,
    buf: BytesMut,
    /// Input arrived since the last look.
    pub input_seen: bool,
}

impl Filter {
    /// Create a filter already past the RFB handshake (used when the proxy handled handshake +
    /// backend auth itself and now relays post-ClientInit messages).
    pub fn post_init() -> Self {
        Self {
            stage: Stage::Messages,
            buf: BytesMut::new(),
            input_seen: false,
        }
    }

    /// Append bytes for wayvnc into `out` (reusable buffer; zero per-message allocations in steady
    /// state). Input (keys, pointer, clipboard) passes only when `taken`.
    pub fn feed_into(&mut self, data: &[u8], taken: bool, out: &mut Vec<u8>) -> anyhow::Result<()> {
        self.buf.extend_from_slice(data);
        self.input_seen = false;
        loop {
            let need = match self.stage {
                Stage::Version => 12,
                Stage::Security | Stage::Init => 1,
                Stage::Messages => match message_len(&self.buf)? {
                    Some(n) => n,
                    None => return Ok(()),
                },
            };
            if self.buf.len() < need {
                return Ok(());
            }
            match self.stage {
                Stage::Version => {
                    anyhow::ensure!(self.buf.starts_with(b"RFB 003."), "not an RFB version");
                    out.extend_from_slice(&self.buf[..need]);
                    self.buf.advance(need);
                    self.stage = Stage::Security;
                }
                Stage::Security => {
                    anyhow::ensure!(
                        self.buf[0] == 1,
                        "security type {} (only None)",
                        self.buf[0]
                    );
                    out.push(self.buf[0]);
                    self.buf.advance(1);
                    self.stage = Stage::Init;
                }
                Stage::Init => {
                    out.push(self.buf[0]);
                    self.buf.advance(1);
                    self.stage = Stage::Messages;
                }
                Stage::Messages => {
                    let input = is_input(&self.buf[..need]);
                    self.input_seen |= input;
                    if !input || taken {
                        out.extend_from_slice(&self.buf[..need]);
                    }
                    self.buf.advance(need);
                }
            }
        }
    }

    /// Convenience wrapper returning a newly allocated `Vec<u8>`.
    pub fn feed(&mut self, data: &[u8], taken: bool) -> anyhow::Result<Vec<u8>> {
        let mut out = Vec::with_capacity(data.len());
        self.feed_into(data, taken, &mut out)?;
        Ok(out)
    }
}

/// Keys, pointer, clipboard (and QEMU's extended key event).
#[inline]
fn is_input(msg: &[u8]) -> bool {
    matches!(msg[0], 4..=6) || (msg[0] == 255 && msg.get(1) == Some(&0))
}

/// The length of the client message at the start of `b`, `None` if more is needed to tell.
#[inline]
fn message_len(b: &[u8]) -> anyhow::Result<Option<usize>> {
    let Some(&kind) = b.first() else {
        return Ok(None);
    };
    let u16_at = |i: usize| {
        b.get(i..i + 2)
            .map(|s| u16::from_be_bytes([s[0], s[1]]) as usize)
    };
    let u32_at = |i: usize| {
        b.get(i..i + 4)
            .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    };
    let n = match kind {
        0 => Some(20),                     // SetPixelFormat
        2 => u16_at(2).map(|n| 4 + 4 * n), // SetEncodings
        3 => Some(10),                     // FramebufferUpdateRequest
        4 => Some(8),                      // KeyEvent
        5 => Some(6),                      // PointerEvent
        6 => u32_at(4).map(|n| {
            // ClientCutText; a negative length is the extended clipboard's.
            let n = (n as i32).unsigned_abs() as usize;
            8 + n
        }),
        150 => Some(10),                               // EnableContinuousUpdates
        248 => b.get(8).map(|n| 9 + *n as usize),      // ClientFence
        250 => Some(4),                                // xvp
        251 => b.get(6).map(|n| 8 + 16 * *n as usize), // SetDesktopSize
        255 => match b.get(1) {
            None => None,
            Some(0) => Some(12), // QEMU extended key event
            Some(1) => u16_at(2).map(|op| if op == 2 { 10 } else { 4 }), // QEMU audio
            Some(s) => anyhow::bail!("QEMU message {s}"),
        },
        k => anyhow::bail!("client message {k}"),
    };
    if let Some(n) = n {
        anyhow::ensure!(n <= 32 << 20, "a client message of {n} bytes");
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handshake() -> Vec<u8> {
        let mut v = b"RFB 003.008\n".to_vec();
        v.push(1); // None
        v.push(1); // shared
        v
    }

    #[test]
    fn input_passes_only_when_taken() {
        let key = [4u8, 1, 0, 0, 0, 0, 0, 0x61];
        let pointer = [5u8, 1, 0, 10, 0, 20];
        let update = [3u8, 1, 0, 0, 0, 0, 5, 0, 3, 32];
        let mut f = Filter::default();
        let mut all = handshake();
        all.extend(update);
        all.extend(key);
        all.extend(pointer);
        let out = f.feed(&all, false).unwrap();
        let mut want = handshake();
        want.extend(update);
        assert_eq!(out, want);
        assert!(f.input_seen);
        let mut both = key.to_vec();
        both.extend(pointer);
        assert_eq!(f.feed(&both, true).unwrap(), both);
    }

    #[test]
    fn messages_split_anywhere() {
        let mut enc = vec![2u8, 0, 0, 2];
        enc.extend([0, 0, 0, 7, 0xff, 0xff, 0xff, 0x11]);
        let mut cut = vec![6u8, 0, 0, 0, 0, 0, 0, 3];
        cut.extend(b"abc");
        let mut stream = handshake();
        stream.extend(&enc);
        stream.extend(&cut);
        let mut f = Filter::default();
        let mut out = vec![];
        for b in &stream {
            f.feed_into(&[*b], true, &mut out).unwrap();
        }
        assert_eq!(out, stream);
        // Without taking over, the clipboard stays out.
        let mut f = Filter::default();
        let out = f.feed(&stream, false).unwrap();
        assert_eq!(out.len(), stream.len() - cut.len());
    }

    #[test]
    fn strange_streams_end() {
        let mut f = Filter::default();
        assert!(f.feed(b"GET / HTTP/1.1\r\n", false).is_err());
        let mut f = Filter::default();
        let mut s = b"RFB 003.008\n".to_vec();
        s.push(2); // VNC auth: not ours
        assert!(f.feed(&s, false).is_err());
        let mut f = Filter::default();
        let mut s = handshake();
        s.push(77);
        assert!(f.feed(&s, true).is_err());
    }
}
