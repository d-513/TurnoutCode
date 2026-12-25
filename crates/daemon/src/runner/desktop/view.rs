//! RFB client-to-server filtering for the user's view of a chat's screen.
//!
//! The node reads what the viewer sends (RFB client messages are few and simply framed) and lets
//! keys, pointer and clipboard through only while the user has taken over; everything from the
//! VNC server passes as it is.

#[cfg(target_os = "linux")]
use super::Desktops;
#[cfg(target_os = "linux")]
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
#[cfg(target_os = "linux")]
use turnout_protocol::ids::BlockId;

#[cfg(target_os = "linux")]
impl Desktops {
    /// Serve one viewer until either side ends.
    pub async fn view<W, R>(&self, chat: BlockId, mut send: W, mut recv: R) -> anyhow::Result<()>
    where
        W: AsyncWrite + Unpin + Send,
        R: AsyncRead + Unpin + Send,
    {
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
            let _ = tokio::io::copy(&mut vr, &mut send).await;
            let _ = send.shutdown().await;
        };
        let up = async {
            let mut filter = Filter::default();
            let mut buf = vec![0u8; 16 * 1024];
            loop {
                let n = match recv.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                let out = match filter.feed(&buf[..n], d.is_taken()) {
                    Ok(o) => o,
                    Err(e) => {
                        tracing::debug!(error = %e, "viewer sent something else than RFB");
                        break;
                    }
                };
                if (filter.input_seen && d.is_taken()) || !out.is_empty() {
                    d.touch();
                }
                if !out.is_empty() && vw.write_all(&out).await.is_err() {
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

/// Reads client-to-server RFB and keeps what may pass.
#[derive(Debug, Default)]
pub struct Filter {
    stage: Stage,
    buf: Vec<u8>,
    /// Input arrived since the last look.
    pub input_seen: bool,
}

impl Filter {
    /// Create a filter already past the RFB handshake (used when the proxy handled handshake +
    /// backend auth itself and now relays post-ClientInit messages).
    pub fn post_init() -> Self {
        Self {
            stage: Stage::Messages,
            buf: Vec::new(),
            input_seen: false,
        }
    }

    /// Bytes from the viewer -> bytes for wayvnc. Input (keys, pointer, clipboard) only when
    /// `taken`. `Err`: not RFB as we know it; the connection ends.
    pub fn feed(&mut self, data: &[u8], taken: bool) -> anyhow::Result<Vec<u8>> {
        self.buf.extend_from_slice(data);
        self.input_seen = false;
        let mut out = vec![];
        loop {
            let need = match self.stage {
                Stage::Version => 12,
                Stage::Security | Stage::Init => 1,
                Stage::Messages => match message_len(&self.buf)? {
                    Some(n) => n,
                    None => return Ok(out),
                },
            };
            if self.buf.len() < need {
                return Ok(out);
            }
            let msg: Vec<u8> = self.buf.drain(..need).collect();
            match self.stage {
                Stage::Version => {
                    anyhow::ensure!(msg.starts_with(b"RFB 003."), "not an RFB version");
                    self.stage = Stage::Security;
                    out.extend(msg);
                }
                Stage::Security => {
                    anyhow::ensure!(msg[0] == 1, "security type {} (only None)", msg[0]);
                    self.stage = Stage::Init;
                    out.extend(msg);
                }
                Stage::Init => {
                    self.stage = Stage::Messages;
                    out.extend(msg);
                }
                Stage::Messages => {
                    let input = is_input(&msg);
                    self.input_seen |= input;
                    if !input || taken {
                        out.extend(msg);
                    }
                }
            }
        }
    }
}

/// Keys, pointer, clipboard (and QEMU's extended key event).
fn is_input(msg: &[u8]) -> bool {
    matches!(msg[0], 4..=6) || (msg[0] == 255 && msg.get(1) == Some(&0))
}

/// The length of the client message at the start of `b`, `None` if more is needed to tell.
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
            out.extend(f.feed(&[*b], true).unwrap());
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
