//! Minimal, pure-Rust RFB 3.8 (VNC) client and auth-translating relay.
//!
//! Used by the macOS Tart VM backend (`macos.rs`) to drive a headless macOS VM over its localhost
//! VNC server (`tart run --no-graphics --vnc-experimental`) without touching the host's cursor,
//! keyboard, focus, or clipboard, and to relay `StreamHeader::Vnc` to Turnout's authenticated
//! noVNC viewer with `view::Filter` take-over gating.
//!
//! Zero extra crate dependencies: implements RFC 6143 handshake (SecurityType None = 1 and VNC
//! Authentication = 2 with standard DES ECB), Raw + CopyRect framebuffer updates, PointerEvent,
//! KeyEvent, and ClientCutText / ServerCutText.

use anyhow::{Context, anyhow, bail};
use image::{ImageFormat, RgbaImage};
use std::io::Cursor;
use std::net::SocketAddr;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

/// Handshake result from connecting to an RFB 3.8 server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerInit {
    pub width: u16,
    pub height: u16,
    pub name: String,
    /// Raw ServerInit bytes (starting with width..name) for relaying to a downstream viewer.
    pub raw: Vec<u8>,
}

/// Active RFB 3.8 client session against a single VNC server.
pub struct Client {
    stream: TcpStream,
    pub width: u32,
    pub height: u32,
    pub name: String,
    /// RGBA framebuffer (`width * height * 4`), updated incrementally on `capture()`.
    fb: Vec<u8>,
    /// Last clipboard text sent by the server (`ServerCutText`).
    clipboard: String,
}

/// Connect to an RFB 3.8 server, complete authentication (`None` or `VNC Auth`), and send
/// `ClientInit(shared = 1)`.
pub async fn handshake(
    stream: &mut TcpStream,
    password: Option<&str>,
) -> anyhow::Result<ServerInit> {
    let mut ver = [0u8; 12];
    stream
        .read_exact(&mut ver)
        .await
        .context("reading RFB server version")?;
    anyhow::ensure!(ver.starts_with(b"RFB "), "not an RFB server: {ver:?}");
    stream.write_all(b"RFB 003.008\n").await?;

    let n = stream.read_u8().await? as usize;
    if n == 0 {
        let len = stream.read_u32().await? as usize;
        let mut msg = vec![0u8; len.min(4096)];
        stream.read_exact(&mut msg).await?;
        bail!(
            "VNC server refused connection: {}",
            String::from_utf8_lossy(&msg)
        );
    }
    let mut types = vec![0u8; n];
    stream.read_exact(&mut types).await?;

    if types.contains(&1) {
        // SecurityType 1: None
        stream.write_all(&[1]).await?;
    } else if types.contains(&2) {
        // SecurityType 2: VNC Authentication (DES challenge-response)
        let pass = password.ok_or_else(|| {
            anyhow!("VNC server requires VNC authentication (type 2), but no password was given")
        })?;
        stream.write_all(&[2]).await?;
        let mut challenge = [0u8; 16];
        stream.read_exact(&mut challenge).await?;
        let response = vnc_des_response(pass, &challenge);
        stream.write_all(&response).await?;
    } else {
        bail!("VNC server offered unsupported security types: {types:?}");
    }

    let result = stream.read_u32().await?;
    if result != 0 {
        let mut reason = String::new();
        if let Ok(len) = stream.read_u32().await {
            let mut buf = vec![0u8; (len as usize).min(4096)];
            if stream.read_exact(&mut buf).await.is_ok() {
                reason = format!(": {}", String::from_utf8_lossy(&buf));
            }
        }
        bail!("VNC authentication failed (code {result}){reason}");
    }

    // ClientInit: shared = 1 so the agent and user viewer can share the screen.
    stream.write_all(&[1]).await?;

    let mut head = [0u8; 24];
    stream.read_exact(&mut head).await?;
    let width = u16::from_be_bytes([head[0], head[1]]);
    let height = u16::from_be_bytes([head[2], head[3]]);
    let name_len = u32::from_be_bytes([head[20], head[21], head[22], head[23]]) as usize;
    anyhow::ensure!(name_len <= 1024 * 64, "ServerInit name too long");
    let mut name_bytes = vec![0u8; name_len];
    stream.read_exact(&mut name_bytes).await?;
    let mut raw = Vec::with_capacity(24 + name_len);
    raw.extend_from_slice(&head);
    raw.extend_from_slice(&name_bytes);
    Ok(ServerInit {
        width,
        height,
        name: String::from_utf8_lossy(&name_bytes).into_owned(),
        raw,
    })
}

impl Client {
    /// Connect and configure a 32-bit little-endian RGBA pixel format + Raw/CopyRect encodings.
    pub async fn connect(addr: SocketAddr, password: Option<&str>) -> anyhow::Result<Self> {
        let mut stream = TcpStream::connect(addr)
            .await
            .with_context(|| format!("connecting to VNC at {addr}"))?;
        let _ = stream.set_nodelay(true);
        let init = handshake(&mut stream, password).await?;
        let w = init.width as u32;
        let h = init.height as u32;
        anyhow::ensure!(w > 0 && h > 0, "VNC server reported empty screen {w}x{h}");

        // SetPixelFormat: 32bpp, depth 24, little-endian, true-color, R@0 G@8 B@16 -> RGBA bytes!
        let mut pf = [0u8; 20];
        pf[0] = 0; // SetPixelFormat
        pf[4] = 32; // bits-per-pixel
        pf[5] = 24; // depth
        pf[6] = 0; // big-endian = false
        pf[7] = 1; // true-colour = true
        pf[8..10].copy_from_slice(&255u16.to_be_bytes()); // red-max
        pf[10..12].copy_from_slice(&255u16.to_be_bytes()); // green-max
        pf[12..14].copy_from_slice(&255u16.to_be_bytes()); // blue-max
        pf[14] = 0; // red-shift
        pf[15] = 8; // green-shift
        pf[16] = 16; // blue-shift
        stream.write_all(&pf).await?;

        // SetEncodings: Raw (0), CopyRect (1), DesktopSize (-223).
        let mut enc = Vec::with_capacity(4 + 12);
        enc.extend_from_slice(&[2, 0, 0, 3]);
        enc.extend_from_slice(&0i32.to_be_bytes());
        enc.extend_from_slice(&1i32.to_be_bytes());
        enc.extend_from_slice(&(-223i32).to_be_bytes());
        stream.write_all(&enc).await?;

        Ok(Self {
            stream,
            width: w,
            height: h,
            name: init.name,
            fb: vec![0u8; (w as usize) * (h as usize) * 4],
            clipboard: String::new(),
        })
    }

    /// Request a full framebuffer update and decode it into an RGBA image.
    pub async fn capture(&mut self) -> anyhow::Result<RgbaImage> {
        let mut req = [0u8; 10];
        req[0] = 3; // FramebufferUpdateRequest
        req[1] = 0; // incremental = false (full refresh)
        req[2..4].copy_from_slice(&0u16.to_be_bytes());
        req[4..6].copy_from_slice(&0u16.to_be_bytes());
        req[6..8].copy_from_slice(&(self.width as u16).to_be_bytes());
        req[8..10].copy_from_slice(&(self.height as u16).to_be_bytes());
        self.stream.write_all(&req).await?;

        loop {
            let msg = self.stream.read_u8().await?;
            match msg {
                0 => {
                    // FramebufferUpdate
                    let _pad = self.stream.read_u8().await?;
                    let rects = self.stream.read_u16().await?;
                    for _ in 0..rects {
                        let rx = self.stream.read_u16().await? as usize;
                        let ry = self.stream.read_u16().await? as usize;
                        let rw = self.stream.read_u16().await? as usize;
                        let rh = self.stream.read_u16().await? as usize;
                        let enc = self.stream.read_i32().await?;
                        match enc {
                            0 => {
                                // Raw: rw * rh * 4 bytes in R,G,B,pad order.
                                let len = rw * rh * 4;
                                let mut buf = vec![0u8; len];
                                self.stream.read_exact(&mut buf).await?;
                                let w = self.width as usize;
                                let h = self.height as usize;
                                for row in 0..rh {
                                    let dy = ry + row;
                                    if dy >= h {
                                        continue;
                                    }
                                    let src_off = row * rw * 4;
                                    let max_cols = rw.min(w.saturating_sub(rx));
                                    for col in 0..max_cols {
                                        let si = src_off + col * 4;
                                        let di = (dy * w + rx + col) * 4;
                                        self.fb[di] = buf[si];
                                        self.fb[di + 1] = buf[si + 1];
                                        self.fb[di + 2] = buf[si + 2];
                                        self.fb[di + 3] = 255;
                                    }
                                }
                            }
                            1 => {
                                // CopyRect
                                let sx = self.stream.read_u16().await? as usize;
                                let sy = self.stream.read_u16().await? as usize;
                                let w = self.width as usize;
                                let h = self.height as usize;
                                let mut copy = vec![0u8; rw * rh * 4];
                                for row in 0..rh {
                                    if sy + row >= h {
                                        continue;
                                    }
                                    let cols = rw.min(w.saturating_sub(sx));
                                    let src = ((sy + row) * w + sx) * 4;
                                    copy[row * rw * 4..row * rw * 4 + cols * 4]
                                        .copy_from_slice(&self.fb[src..src + cols * 4]);
                                }
                                for row in 0..rh {
                                    if ry + row >= h {
                                        continue;
                                    }
                                    let cols = rw.min(w.saturating_sub(rx));
                                    let dst = ((ry + row) * w + rx) * 4;
                                    self.fb[dst..dst + cols * 4].copy_from_slice(
                                        &copy[row * rw * 4..row * rw * 4 + cols * 4],
                                    );
                                }
                            }
                            -223 => {
                                // DesktopSize pseudo-encoding
                                self.width = rw as u32;
                                self.height = rh as u32;
                                self.fb = vec![0u8; rw * rh * 4];
                            }
                            other => bail!("unsupported RFB encoding {other}"),
                        }
                    }
                    let img = RgbaImage::from_raw(self.width, self.height, self.fb.clone())
                        .ok_or_else(|| anyhow!("framebuffer dimensions mismatch"))?;
                    return Ok(img);
                }
                1 => {
                    // SetColourMapEntries
                    let _pad = self.stream.read_u8().await?;
                    let _first = self.stream.read_u16().await?;
                    let count = self.stream.read_u16().await? as usize;
                    let mut skip = vec![0u8; count * 6];
                    self.stream.read_exact(&mut skip).await?;
                }
                2 => {
                    // Bell
                }
                3 => {
                    // ServerCutText
                    let mut pad = [0u8; 3];
                    self.stream.read_exact(&mut pad).await?;
                    let len = self.stream.read_u32().await? as usize;
                    anyhow::ensure!(len <= 4 << 20, "ServerCutText too large");
                    let mut text = vec![0u8; len];
                    self.stream.read_exact(&mut text).await?;
                    self.clipboard = String::from_utf8_lossy(&text).into_owned();
                }
                other => bail!("unexpected RFB server message {other}"),
            }
        }
    }

    pub async fn pointer(&mut self, mask: u8, x: u16, y: u16) -> anyhow::Result<()> {
        let mut msg = [0u8; 6];
        msg[0] = 5; // PointerEvent
        msg[1] = mask;
        msg[2..4].copy_from_slice(&x.to_be_bytes());
        msg[4..6].copy_from_slice(&y.to_be_bytes());
        self.stream.write_all(&msg).await?;
        Ok(())
    }

    pub async fn key(&mut self, down: bool, keysym: u32) -> anyhow::Result<()> {
        let mut msg = [0u8; 8];
        msg[0] = 4; // KeyEvent
        msg[1] = u8::from(down);
        msg[4..8].copy_from_slice(&keysym.to_be_bytes());
        self.stream.write_all(&msg).await?;
        Ok(())
    }

    pub async fn set_clipboard(&mut self, text: &str) -> anyhow::Result<()> {
        let bytes = text.as_bytes();
        let mut msg = Vec::with_capacity(8 + bytes.len());
        msg.extend_from_slice(&[6, 0, 0, 0]);
        msg.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        msg.extend_from_slice(bytes);
        self.stream.write_all(&msg).await?;
        self.clipboard = text.to_owned();
        Ok(())
    }

    pub fn clipboard(&self) -> &str {
        &self.clipboard
    }
}

/// Encode an `RgbaImage` as JPEG (downscaled if needed so longest side ≤ `max_side`).
pub fn encode_jpeg(img: &RgbaImage, max_side: u32) -> anyhow::Result<(Vec<u8>, f64)> {
    let (w, h) = img.dimensions();
    let long = w.max(h).max(1);
    let (dyn_img, scale) = if long > max_side {
        let s = max_side as f64 / long as f64;
        let nw = ((w as f64 * s).round() as u32).max(1);
        let nh = ((h as f64 * s).round() as u32).max(1);
        let resized = image::imageops::resize(img, nw, nh, image::imageops::FilterType::Triangle);
        (image::DynamicImage::ImageRgba8(resized).to_rgb8(), 1.0 / s)
    } else {
        (image::DynamicImage::ImageRgba8(img.clone()).to_rgb8(), 1.0)
    };
    let mut out = Cursor::new(Vec::new());
    dyn_img.write_to(&mut out, ImageFormat::Jpeg)?;
    Ok((out.into_inner(), scale))
}

/// Relay an authenticated Turnout viewer (`send`/`recv`, expecting SecurityType = None) to a
/// backend VNC server at `addr` (which may require VNC Auth via `password`), filtering client
/// input with [`super::view::Filter`] until `is_taken()` is true.
pub async fn proxy_vnc<W, R>(
    addr: SocketAddr,
    password: Option<&str>,
    mut send: W,
    mut recv: R,
    is_taken: impl Fn() -> bool + Send,
    on_activity: impl Fn() + Send,
) -> anyhow::Result<()>
where
    W: AsyncWrite + Unpin + Send,
    R: AsyncRead + Unpin + Send,
{
    let mut upstream = TcpStream::connect(addr)
        .await
        .with_context(|| format!("connecting to VNC at {addr}"))?;
    let _ = upstream.set_nodelay(true);
    let init = handshake(&mut upstream, password).await?;

    // Downstream handshake with Turnout's noVNC client: always SecurityType 1 (None), because
    // the WebSocket is already authenticated by Turnout's Hub session.
    send.write_all(b"RFB 003.008\n").await?;
    let mut cver = [0u8; 12];
    recv.read_exact(&mut cver).await?;
    anyhow::ensure!(cver.starts_with(b"RFB 003."), "viewer sent non-RFB version");
    // 1 security type: None (1)
    send.write_all(&[1, 1]).await?;
    let mut chosen = [0u8; 1];
    recv.read_exact(&mut chosen).await?;
    anyhow::ensure!(chosen[0] == 1, "viewer chose unsupported security type");
    // SecurityResult: OK (0)
    send.write_all(&[0, 0, 0, 0]).await?;
    // ClientInit (1 byte)
    let mut cinit = [0u8; 1];
    recv.read_exact(&mut cinit).await?;
    // Forward upstream's ServerInit directly.
    send.write_all(&init.raw).await?;

    let (mut vr, mut vw) = upstream.into_split();
    let down = async {
        let _ = tokio::io::copy(&mut vr, &mut send).await;
        let _ = send.shutdown().await;
    };
    let up = async {
        let mut filter = super::view::Filter::post_init();
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            let n = match recv.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            let taken = is_taken();
            let out = match filter.feed(&buf[..n], taken) {
                Ok(o) => o,
                Err(e) => {
                    tracing::debug!(error = %e, "viewer sent something else than RFB");
                    break;
                }
            };
            if (filter.input_seen && taken) || !out.is_empty() {
                on_activity();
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

// ---------------------------------------------------------------------------
// Standard VNC Authentication (RFC 6143 §7.2.2): DES-ECB with bit-reversed key
// ---------------------------------------------------------------------------

/// Encrypt a 16-byte RFB challenge using the first 8 bytes of `password` (NUL-padded, bits
/// reversed per byte as specified by VNC Authentication).
pub fn vnc_des_response(password: &str, challenge: &[u8; 16]) -> [u8; 16] {
    let mut key = [0u8; 8];
    for (i, b) in password.as_bytes().iter().take(8).enumerate() {
        key[i] = b.reverse_bits();
    }
    let subkeys = des_subkeys(u64::from_be_bytes(key));
    let b0 = des_encrypt_block(
        u64::from_be_bytes(challenge[..8].try_into().unwrap()),
        &subkeys,
    );
    let b1 = des_encrypt_block(
        u64::from_be_bytes(challenge[8..].try_into().unwrap()),
        &subkeys,
    );
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&b0.to_be_bytes());
    out[8..].copy_from_slice(&b1.to_be_bytes());
    out
}

#[rustfmt::skip]
const IP: [u8; 64] = [
    58,50,42,34,26,18,10,2, 60,52,44,36,28,20,12,4,
    62,54,46,38,30,22,14,6, 64,56,48,40,32,24,16,8,
    57,49,41,33,25,17, 9,1, 59,51,43,35,27,19,11,3,
    61,53,45,37,29,21,13,5, 63,55,47,39,31,23,15,7,
];
#[rustfmt::skip]
const FP: [u8; 64] = [
    40,8,48,16,56,24,64,32, 39,7,47,15,55,23,63,31,
    38,6,46,14,54,22,62,30, 37,5,45,13,53,21,61,29,
    36,4,44,12,52,20,60,28, 35,3,43,11,51,19,59,27,
    34,2,42,10,50,18,58,26, 33,1,41, 9,49,17,57,25,
];
#[rustfmt::skip]
const E: [u8; 48] = [
    32, 1, 2, 3, 4, 5,  4, 5, 6, 7, 8, 9,
     8, 9,10,11,12,13, 12,13,14,15,16,17,
    16,17,18,19,20,21, 20,21,22,23,24,25,
    24,25,26,27,28,29, 28,29,30,31,32, 1,
];
#[rustfmt::skip]
const P: [u8; 32] = [
    16, 7,20,21,29,12,28,17,  1,15,23,26, 5,18,31,10,
     2, 8,24,14,32,27, 3, 9, 19,13,30, 6,22,11, 4,25,
];
#[rustfmt::skip]
const PC1: [u8; 56] = [
    57,49,41,33,25,17, 9,  1,58,50,42,34,26,18,
    10, 2,59,51,43,35,27, 19,11, 3,60,52,44,36,
    63,55,47,39,31,23,15,  7,62,54,46,38,30,22,
    14, 6,61,53,45,37,29, 21,13, 5,28,20,12, 4,
];
#[rustfmt::skip]
const PC2: [u8; 48] = [
    14,17,11,24, 1, 5,  3,28,15, 6,21,10,
    23,19,12, 4,26, 8, 16, 7,27,20,13, 2,
    41,52,31,37,47,55, 30,40,51,45,33,48,
    44,49,39,56,34,53, 46,42,50,36,29,32,
];
const SHIFTS: [u32; 16] = [1, 1, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 1];
#[rustfmt::skip]
const SBOX: [[u8; 64]; 8] = [
    [14,4,13,1,2,15,11,8,3,10,6,12,5,9,0,7, 0,15,7,4,14,2,13,1,10,6,12,11,9,5,3,8,
      4,1,14,8,13,6,2,11,15,12,9,7,3,10,5,0, 15,12,8,2,4,9,1,7,5,11,3,14,10,0,6,13],
    [15,1,8,14,6,11,3,4,9,7,2,13,12,0,5,10, 3,13,4,7,15,2,8,14,12,0,1,10,6,9,11,5,
      0,14,7,11,10,4,13,1,5,8,12,6,9,3,2,15, 13,8,10,1,3,15,4,2,11,6,7,12,0,5,14,9],
    [10,0,9,14,6,3,15,5,1,13,12,7,11,4,2,8, 13,7,0,9,3,4,6,10,2,8,5,14,12,11,15,1,
     13,6,4,9,8,15,3,0,11,1,2,12,5,10,14,7,  1,10,13,0,6,9,8,7,4,15,14,3,11,5,2,12],
    [ 7,13,14,3,0,6,9,10,1,2,8,5,11,12,4,15, 13,8,11,5,6,15,0,3,4,7,2,12,1,10,14,9,
     10,6,9,0,12,11,7,13,15,1,3,14,5,2,8,4,   3,15,0,6,10,1,13,8,9,4,5,11,12,7,2,14],
    [ 2,12,4,1,7,10,11,6,8,5,3,15,13,0,14,9, 14,11,2,12,4,7,13,1,5,0,15,10,3,9,8,6,
      4,2,1,11,10,13,7,8,15,9,12,5,6,3,0,14, 11,8,12,7,1,14,2,13,6,15,0,9,10,4,5,3],
    [12,1,10,15,9,2,6,8,0,13,3,4,14,7,5,11, 10,15,4,2,7,12,9,5,6,1,13,14,0,11,3,8,
      9,14,15,5,2,8,12,3,7,0,4,10,1,13,11,6,  4,3,2,12,9,5,15,10,11,14,1,7,6,0,8,13],
    [ 4,11,2,14,15,0,8,13,3,12,9,7,5,10,6,1, 13,0,11,7,4,9,1,10,14,3,5,12,2,15,8,6,
      1,4,11,13,12,3,7,14,10,15,6,8,0,5,9,2,  6,11,13,8,1,4,10,7,9,5,0,15,14,2,3,12],
    [13,2,8,4,6,15,11,1,10,9,3,14,5,0,12,7,  1,15,13,8,10,3,7,4,12,5,6,11,0,14,9,2,
      7,11,4,1,9,12,14,2,0,6,10,13,15,3,5,8,  2,1,14,7,4,10,8,13,15,12,9,0,3,5,6,11],
];

fn permute(input: u64, in_bits: usize, table: &[u8]) -> u64 {
    let mut out = 0u64;
    for &pos in table {
        let bit = (input >> (in_bits - pos as usize)) & 1;
        out = (out << 1) | bit;
    }
    out
}

fn des_subkeys(key64: u64) -> [u64; 16] {
    let k56 = permute(key64, 64, &PC1);
    let mut c = (k56 >> 28) & 0x0fff_ffff;
    let mut d = k56 & 0x0fff_ffff;
    let mut sub = [0u64; 16];
    for (i, &s) in SHIFTS.iter().enumerate() {
        c = ((c << s) | (c >> (28 - s))) & 0x0fff_ffff;
        d = ((d << s) | (d >> (28 - s))) & 0x0fff_ffff;
        sub[i] = permute((c << 28) | d, 56, &PC2);
    }
    sub
}

fn des_encrypt_block(block: u64, subkeys: &[u64; 16]) -> u64 {
    let p = permute(block, 64, &IP);
    let mut l = (p >> 32) as u32;
    let mut r = p as u32;
    for &k in subkeys {
        let exp = permute(r as u64, 32, &E) ^ k;
        let mut s_out = 0u32;
        for (i, box_tbl) in SBOX.iter().enumerate() {
            let chunk = ((exp >> (42 - i * 6)) & 0x3f) as usize;
            let row = ((chunk & 0x20) >> 4) | (chunk & 1);
            let col = (chunk >> 1) & 0x0f;
            s_out = (s_out << 4) | (box_tbl[row * 16 + col] as u32);
        }
        let f = permute(s_out as u64, 32, &P) as u32;
        let next_r = l ^ f;
        l = r;
        r = next_r;
    }
    permute(((r as u64) << 32) | (l as u64), 64, &FP)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    use tokio::net::TcpListener;

    #[test]
    fn des_matches_nist_standard_vector() {
        // FIPS 81 / NIST SP 800-17 standard test vector:
        // Key = 0x133457799BBCDFF1, Plain = 0x0123456789ABCDEF -> Cipher = 0x85E813540F0AB405
        let sub = des_subkeys(0x1334_5779_9BBC_DFF1);
        assert_eq!(
            des_encrypt_block(0x0123_4567_89AB_CDEF, &sub),
            0x85E8_1354_0F0A_B405
        );
    }

    #[test]
    fn vnc_des_is_deterministic_and_bit_reverses_key() {
        let ch = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let r1 = vnc_des_response("secret", &ch);
        let r2 = vnc_des_response("secret", &ch);
        let r3 = vnc_des_response("other", &ch);
        assert_eq!(r1, r2);
        assert_ne!(r1, r3);
        // VNC truncates passwords at 8 bytes.
        assert_eq!(
            vnc_des_response("12345678extra", &ch),
            vnc_des_response("12345678", &ch)
        );
    }

    /// Minimal in-process RFB 3.8 test server supporting SecurityType 2 (VNC Auth), Raw
    /// FramebufferUpdate, PointerEvent, KeyEvent, and ClientCutText.
    pub(crate) async fn spawn_mock_rfb(
        password: Option<&'static str>,
        w: u16,
        h: u16,
    ) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let log: Arc<Mutex<Vec<String>>> = Default::default();
        let log_task = log.clone();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let log = log_task.clone();
                tokio::spawn(async move {
                    if s.write_all(b"RFB 003.008\n").await.is_err() {
                        return;
                    }
                    let mut v = [0u8; 12];
                    if s.read_exact(&mut v).await.is_err() {
                        return;
                    }
                    if let Some(pass) = password {
                        let _ = s.write_all(&[1, 2]).await;
                        let mut chosen = [0u8; 1];
                        if s.read_exact(&mut chosen).await.is_err() || chosen[0] != 2 {
                            return;
                        }
                        let ch = [0x42u8; 16];
                        let _ = s.write_all(&ch).await;
                        let mut resp = [0u8; 16];
                        if s.read_exact(&mut resp).await.is_err() {
                            return;
                        }
                        if resp != vnc_des_response(pass, &ch) {
                            let _ = s.write_all(&1u32.to_be_bytes()).await;
                            return;
                        }
                    } else {
                        let _ = s.write_all(&[1, 1]).await;
                        let mut chosen = [0u8; 1];
                        if s.read_exact(&mut chosen).await.is_err() || chosen[0] != 1 {
                            return;
                        }
                    }
                    let _ = s.write_all(&0u32.to_be_bytes()).await;
                    let mut cinit = [0u8; 1];
                    if s.read_exact(&mut cinit).await.is_err() {
                        return;
                    }
                    let name = b"macOS VM";
                    let mut init = Vec::with_capacity(24 + name.len());
                    init.extend_from_slice(&w.to_be_bytes());
                    init.extend_from_slice(&h.to_be_bytes());
                    init.extend_from_slice(&[
                        32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0,
                    ]);
                    init.extend_from_slice(&(name.len() as u32).to_be_bytes());
                    init.extend_from_slice(name);
                    if s.write_all(&init).await.is_err() {
                        return;
                    }
                    while let Ok(kind) = s.read_u8().await {
                        match kind {
                            0 => {
                                let mut b = [0u8; 19];
                                if s.read_exact(&mut b).await.is_err() {
                                    break;
                                }
                            }
                            2 => {
                                let _ = s.read_u8().await;
                                let n = s.read_u16().await.unwrap_or(0) as usize;
                                let mut b = vec![0u8; n * 4];
                                if s.read_exact(&mut b).await.is_err() {
                                    break;
                                }
                            }
                            3 => {
                                let mut b = [0u8; 9];
                                if s.read_exact(&mut b).await.is_err() {
                                    break;
                                }
                                // Send one solid warm-paper Raw rectangle (w x h).
                                let mut out =
                                    Vec::with_capacity(16 + (w as usize) * (h as usize) * 4);
                                out.extend_from_slice(&[0, 0, 0, 1]);
                                out.extend_from_slice(&0u16.to_be_bytes());
                                out.extend_from_slice(&0u16.to_be_bytes());
                                out.extend_from_slice(&w.to_be_bytes());
                                out.extend_from_slice(&h.to_be_bytes());
                                out.extend_from_slice(&0i32.to_be_bytes());
                                for _ in 0..(w as usize) * (h as usize) {
                                    out.extend_from_slice(&[0xec, 0xea, 0xe5, 0xff]);
                                }
                                if s.write_all(&out).await.is_err() {
                                    break;
                                }
                            }
                            4 => {
                                let down = s.read_u8().await.unwrap_or(0);
                                let _ = s.read_u16().await;
                                let sym = s.read_u32().await.unwrap_or(0);
                                log.lock().unwrap().push(format!("key:{down}:{sym:#x}"));
                            }
                            5 => {
                                let mask = s.read_u8().await.unwrap_or(0);
                                let x = s.read_u16().await.unwrap_or(0);
                                let y = s.read_u16().await.unwrap_or(0);
                                log.lock().unwrap().push(format!("ptr:{mask}:{x},{y}"));
                            }
                            6 => {
                                let mut pad = [0u8; 3];
                                if s.read_exact(&mut pad).await.is_err() {
                                    break;
                                }
                                let len = s.read_u32().await.unwrap_or(0) as usize;
                                let mut txt = vec![0u8; len];
                                if s.read_exact(&mut txt).await.is_err() {
                                    break;
                                }
                                log.lock()
                                    .unwrap()
                                    .push(format!("cut:{}", String::from_utf8_lossy(&txt)));
                            }
                            _ => break,
                        }
                    }
                });
            }
        });
        (addr, log)
    }

    #[tokio::test]
    async fn client_authenticates_captures_and_drives_mock_rfb() {
        let (addr, log) = spawn_mock_rfb(Some("turnout!"), 64, 48).await;
        // Wrong password fails cleanly.
        assert!(Client::connect(addr, Some("wrong")).await.is_err());

        let mut c = Client::connect(addr, Some("turnout!")).await.unwrap();
        assert_eq!((c.width, c.height), (64, 48));
        assert_eq!(c.name, "macOS VM");

        let img = c.capture().await.unwrap();
        assert_eq!(img.dimensions(), (64, 48));
        assert_eq!(img.get_pixel(0, 0).0, [0xec, 0xea, 0xe5, 255]);
        let (jpeg, scale) = encode_jpeg(&img, 1568).unwrap();
        assert_eq!(scale, 1.0);
        assert!(jpeg.starts_with(&[0xff, 0xd8]));

        c.pointer(1, 10, 20).await.unwrap();
        c.pointer(0, 10, 20).await.unwrap();
        c.key(true, 0x0061).await.unwrap();
        c.key(false, 0x0061).await.unwrap();
        c.set_clipboard("hello").await.unwrap();
        assert_eq!(c.clipboard(), "hello");
        // Capture once more to flush the TCP stream and observe server log.
        let _ = c.capture().await.unwrap();
        let events = log.lock().unwrap().clone();
        assert_eq!(
            events,
            vec![
                "ptr:1:10,20",
                "ptr:0:10,20",
                "key:1:0x61",
                "key:0:0x61",
                "cut:hello"
            ]
        );
    }

    #[tokio::test]
    async fn proxy_translates_vnc_auth_and_gates_input_until_taken() {
        let (addr, log) = spawn_mock_rfb(Some("pass1234"), 80, 60).await;
        let taken = Arc::new(AtomicBool::new(false));
        let (client_end, proxy_end) = tokio::io::duplex(1 << 16);
        let (pr, pw) = tokio::io::split(proxy_end);
        let taken_task = taken.clone();
        let task = tokio::spawn(async move {
            proxy_vnc(
                addr,
                Some("pass1234"),
                pw,
                pr,
                move || taken_task.load(Ordering::SeqCst),
                || {},
            )
            .await
        });

        let (mut cr, mut cw) = tokio::io::split(client_end);
        let mut ver = [0u8; 12];
        cr.read_exact(&mut ver).await.unwrap();
        assert_eq!(&ver, b"RFB 003.008\n");
        cw.write_all(b"RFB 003.008\n").await.unwrap();
        let mut sec = [0u8; 2];
        cr.read_exact(&mut sec).await.unwrap();
        assert_eq!(sec, [1, 1]); // Downstream sees SecurityType None
        cw.write_all(&[1]).await.unwrap();
        let mut ok = [0u8; 4];
        cr.read_exact(&mut ok).await.unwrap();
        assert_eq!(ok, [0, 0, 0, 0]);
        cw.write_all(&[1]).await.unwrap();
        let mut init = [0u8; 32]; // 24 + "macOS VM" (8)
        cr.read_exact(&mut init).await.unwrap();
        assert_eq!(u16::from_be_bytes([init[0], init[1]]), 80);
        assert_eq!(u16::from_be_bytes([init[2], init[3]]), 60);

        // Input while NOT taken over is dropped; FramebufferUpdateRequest passes.
        cw.write_all(&[5, 1, 0, 5, 0, 6]).await.unwrap();
        cw.write_all(&[3, 0, 0, 0, 0, 0, 0, 80, 0, 60])
            .await
            .unwrap();
        let mut fb_head = [0u8; 16];
        cr.read_exact(&mut fb_head).await.unwrap();
        let mut pixels = vec![0u8; 80 * 60 * 4];
        cr.read_exact(&mut pixels).await.unwrap();
        assert!(
            log.lock().unwrap().is_empty(),
            "input before take-over must be dropped"
        );

        // Take over -> input passes through.
        taken.store(true, Ordering::SeqCst);
        cw.write_all(&[5, 1, 0, 7, 0, 8]).await.unwrap();
        cw.write_all(&[3, 0, 0, 0, 0, 0, 0, 80, 0, 60])
            .await
            .unwrap();
        cr.read_exact(&mut fb_head).await.unwrap();
        cr.read_exact(&mut pixels).await.unwrap();
        assert_eq!(log.lock().unwrap().as_slice(), &["ptr:1:7,8"]);

        drop(cw);
        drop(cr);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), task).await;
    }
}
