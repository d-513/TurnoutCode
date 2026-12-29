//! Minimal, fast, pure-Rust RFB 3.8 server for streaming Host Session CUA to noVNC over
//! `StreamHeader::Vnc`.
//!
//! Features:
//! - Standard RFB 3.8 handshake (`Security: None`, `ServerInit`, 32bpp TrueColor).
//! - Negotiates **Tight JPEG** (`encoding = 7`, sub-encoding `0x90`, compact length) with
//!   noVNC's JPEG quality pseudo-encoding (`-32..=-23`), falling back to **Raw** (`0`) if the
//!   client doesn't advertise Tight.
//! - **DesktopSize** (`-223`) pseudo-encoding if display resolution changes mid-stream.
//! - **Dirty-tile diffing** (64×64 tiles): unchanged screens send 0 bytes; changed screens send
//!   only the tightest dirty bounding rectangle!
//! - Client-to-server input (`KeyEvent`, `PointerEvent`, `ClientCutText`) is forwarded to the
//!   host backend only while `taken_over` is true.

use super::coords::{Shot, encode_jpeg};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

const ENC_RAW: i32 = 0;
const ENC_TIGHT: i32 = 7;
const ENC_DESKTOP_SIZE: i32 = -223;
/// Tight JPEG quality pseudo-encodings: -32 (lowest, 0) through -23 (highest, 9).
const ENC_QUALITY_MIN: i32 = -32;
const ENC_QUALITY_MAX: i32 = -23;

/// Tile edge size in pixels for dirty-rect detection.
const TILE: u32 = 64;
/// Maximum streamed dimension (scales down 4K/Retina screens to keep live streaming fast & crisp).
const STREAM_MAX_SIDE: u32 = 1600;
/// Target polling interval between frames when an incremental update is pending.
const FRAME_INTERVAL: Duration = Duration::from_millis(120);

/// Input event forwarded from a remote viewer while `taken_over` is true.
#[derive(Clone, Debug, PartialEq)]
pub enum ViewerInput {
    Pointer {
        /// Logical display x/y in `[0, 1]` normalized coordinates.
        nx: f64,
        ny: f64,
        mask: u8,
    },
    Key {
        keysym: u32,
        down: bool,
    },
    Clipboard(String),
}

/// Client-negotiated RFB preferences.
#[derive(Clone, Debug)]
struct ClientPrefs {
    use_tight: bool,
    desktop_size: bool,
    jpeg_quality: u8,
    /// Client pixel format (defaults to standard 32bpp RGBX little-endian).
    bpp: u8,
    red_shift: u8,
    green_shift: u8,
    blue_shift: u8,
}

impl Default for ClientPrefs {
    fn default() -> Self {
        Self {
            use_tight: false,
            desktop_size: false,
            jpeg_quality: 72,
            bpp: 32,
            red_shift: 16,
            green_shift: 8,
            blue_shift: 0,
        }
    }
}

/// Compute the minimal dirty rectangle `(x, y, w, h)` between `prev` and `curr` RGB frames of the
/// same dimensions, returning `None` when frames are pixel-identical.
pub fn dirty_rect(
    prev: &[u8],
    curr: &[u8],
    width: u32,
    height: u32,
) -> Option<(u32, u32, u32, u32)> {
    let expected = (width as usize) * (height as usize) * 3;
    if prev.len() != expected || curr.len() != expected {
        return Some((0, 0, width, height));
    }
    let stride = (width as usize) * 3;
    let mut min_x = width;
    let mut min_y = height;
    let mut max_x = 0u32;
    let mut max_y = 0u32;

    let mut ty = 0;
    while ty < height {
        let th = TILE.min(height - ty);
        let mut tx = 0;
        while tx < width {
            let tw = TILE.min(width - tx);
            let mut changed = false;
            for row in ty..ty + th {
                let start = (row as usize) * stride + (tx as usize) * 3;
                let end = start + (tw as usize) * 3;
                if prev[start..end] != curr[start..end] {
                    changed = true;
                    break;
                }
            }
            if changed {
                min_x = min_x.min(tx);
                min_y = min_y.min(ty);
                max_x = max_x.max(tx + tw);
                max_y = max_y.max(ty + th);
            }
            tx += TILE;
        }
        ty += TILE;
    }

    if min_x < max_x && min_y < max_y {
        Some((min_x, min_y, max_x - min_x, max_y - min_y))
    } else {
        None
    }
}

/// Downscale a captured frame if either side exceeds `STREAM_MAX_SIDE` so Retina/4K host screens
/// stream at responsive latency and low CPU.
fn fit_stream(shot: Shot) -> (u32, u32, Vec<u8>) {
    let max_side = shot.width.max(shot.height);
    if max_side <= STREAM_MAX_SIDE {
        return (shot.width, shot.height, shot.rgb);
    }
    let Some(img) = image::RgbImage::from_raw(shot.width, shot.height, shot.rgb) else {
        return (shot.width, shot.height, vec![]);
    };
    let scale = f64::from(STREAM_MAX_SIDE) / f64::from(max_side);
    let nw = ((f64::from(shot.width) * scale).round() as u32).max(1);
    let nh = ((f64::from(shot.height) * scale).round() as u32).max(1);
    let resized = image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle);
    (nw, nh, resized.into_raw())
}

/// RFB Tight compact length encoding (1 to 3 bytes).
pub fn write_tight_len(out: &mut Vec<u8>, len: usize) {
    let mut b0 = (len & 0x7f) as u8;
    if len > 0x7f {
        b0 |= 0x80;
        out.push(b0);
        let mut b1 = ((len >> 7) & 0x7f) as u8;
        if len > 0x3fff {
            b1 |= 0x80;
            out.push(b1);
            out.push(((len >> 14) & 0xff) as u8);
        } else {
            out.push(b1);
        }
    } else {
        out.push(b0);
    }
}

/// Encode a single RFB `FramebufferUpdate` message containing rectangle `(x, y, w, h)` using
/// Tight JPEG (`encoding = 7`, control `0x90`) when `prefs.use_tight`, else Raw (`encoding = 0`).
fn encode_rect_update(
    rgb: &[u8],
    frame_w: u32,
    rect: (u32, u32, u32, u32),
    prefs: &ClientPrefs,
) -> anyhow::Result<Vec<u8>> {
    let (rx, ry, rw, rh) = rect;
    let stride = (frame_w as usize) * 3;
    let mut out = Vec::with_capacity(64 * 1024);
    // Message type 0 (FramebufferUpdate), padding, 1 rectangle.
    out.extend_from_slice(&[0u8, 0, 0, 1]);
    out.extend_from_slice(&(rx as u16).to_be_bytes());
    out.extend_from_slice(&(ry as u16).to_be_bytes());
    out.extend_from_slice(&(rw as u16).to_be_bytes());
    out.extend_from_slice(&(rh as u16).to_be_bytes());

    if prefs.use_tight {
        let mut sub = Vec::with_capacity((rw as usize) * (rh as usize) * 3);
        for row in ry..ry + rh {
            let start = (row as usize) * stride + (rx as usize) * 3;
            let end = start + (rw as usize) * 3;
            sub.extend_from_slice(&rgb[start..end]);
        }
        let img = image::RgbImage::from_raw(rw, rh, sub)
            .ok_or_else(|| anyhow::anyhow!("invalid sub-rect dimensions"))?;
        let jpeg = encode_jpeg(&img, prefs.jpeg_quality)?;
        out.extend_from_slice(&ENC_TIGHT.to_be_bytes());
        // Tight JPEG sub-encoding control byte = 0x90 (9 << 4, no stream resets).
        out.push(0x90);
        write_tight_len(&mut out, jpeg.len());
        out.extend_from_slice(&jpeg);
    } else {
        out.extend_from_slice(&ENC_RAW.to_be_bytes());
        let (rs, gs, bs) = (prefs.red_shift, prefs.green_shift, prefs.blue_shift);
        for row in ry..ry + rh {
            let start = (row as usize) * stride + (rx as usize) * 3;
            for px in rgb[start..start + (rw as usize) * 3].chunks_exact(3) {
                let pixel =
                    (u32::from(px[0]) << rs) | (u32::from(px[1]) << gs) | (u32::from(px[2]) << bs);
                if prefs.bpp == 32 {
                    out.extend_from_slice(&pixel.to_le_bytes());
                } else {
                    out.extend_from_slice(&(pixel as u16).to_le_bytes());
                }
            }
        }
    }
    Ok(out)
}

fn encode_desktop_size(w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    out.extend_from_slice(&[0u8, 0, 0, 1]);
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&(w as u16).to_be_bytes());
    out.extend_from_slice(&(h as u16).to_be_bytes());
    out.extend_from_slice(&ENC_DESKTOP_SIZE.to_be_bytes());
    out
}

fn server_init(w: u32, h: u32, name: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(24 + name.len());
    out.extend_from_slice(&(w as u16).to_be_bytes());
    out.extend_from_slice(&(h as u16).to_be_bytes());
    // PixelFormat (16 bytes): 32bpp, depth 24, little-endian, true-color, 8-bit RGB.
    out.push(32); // bits-per-pixel
    out.push(24); // depth
    out.push(0); // big-endian-flag (little-endian)
    out.push(1); // true-colour-flag
    out.extend_from_slice(&255u16.to_be_bytes()); // red-max
    out.extend_from_slice(&255u16.to_be_bytes()); // green-max
    out.extend_from_slice(&255u16.to_be_bytes()); // blue-max
    out.push(16); // red-shift
    out.push(8); // green-shift
    out.push(0); // blue-shift
    out.extend_from_slice(&[0, 0, 0]); // padding
    let nb = name.as_bytes();
    out.extend_from_slice(&(nb.len() as u32).to_be_bytes());
    out.extend_from_slice(nb);
    out
}

/// Serve one noVNC client over `(send, recv)` using `capture` to grab frames and `on_input` to
/// forward viewer input when `is_taken()` is true. Exits promptly and closes `send` when `stop`
/// is cancelled.
#[allow(clippy::too_many_arguments)]
pub async fn serve<W, R, FutShot, FShot, FutIn, FIn, FTaken>(
    mut send: W,
    mut recv: R,
    name: &str,
    stop: CancellationToken,
    mut capture: FShot,
    mut is_taken: FTaken,
    mut on_input: FIn,
) -> anyhow::Result<()>
where
    W: AsyncWrite + Unpin + Send,
    R: AsyncRead + Unpin + Send,
    FutShot: std::future::Future<Output = anyhow::Result<Shot>> + Send,
    FShot: FnMut() -> FutShot + Send,
    FutIn: std::future::Future<Output = ()> + Send,
    FIn: FnMut(ViewerInput) -> FutIn + Send,
    FTaken: FnMut() -> bool + Send,
{
    if stop.is_cancelled() {
        let _ = send.shutdown().await;
        return Ok(());
    }
    // 1. RFB 3.8 handshake.
    send.write_all(b"RFB 003.008\n").await?;
    send.flush().await?;
    let mut ver = [0u8; 12];
    tokio::select! {
        () = stop.cancelled() => {
            let _ = send.shutdown().await;
            return Ok(());
        }
        r = recv.read_exact(&mut ver) => r?,
    };
    anyhow::ensure!(ver.starts_with(b"RFB 003."), "not an RFB client");

    // Security: 1 type = None (1).
    send.write_all(&[1u8, 1u8]).await?;
    send.flush().await?;
    let mut sec = [0u8; 1];
    tokio::select! {
        () = stop.cancelled() => {
            let _ = send.shutdown().await;
            return Ok(());
        }
        r = recv.read_exact(&mut sec) => r?,
    };
    anyhow::ensure!(sec[0] == 1, "unsupported RFB security type {}", sec[0]);
    // SecurityResult: OK (0).
    send.write_all(&0u32.to_be_bytes()).await?;
    send.flush().await?;

    // ClientInit (shared flag).
    let mut client_init = [0u8; 1];
    tokio::select! {
        () = stop.cancelled() => {
            let _ = send.shutdown().await;
            return Ok(());
        }
        r = recv.read_exact(&mut client_init) => r?,
    };

    // Grab initial frame to announce exact stream dimensions.
    let first = tokio::select! {
        () = stop.cancelled() => {
            let _ = send.shutdown().await;
            return Ok(());
        }
        r = capture() => r?,
    };
    let (mut cur_w, mut cur_h, mut prev_rgb) = fit_stream(first);
    let mut have_sent_first = false;

    send.write_all(&server_init(cur_w, cur_h, name)).await?;
    send.flush().await?;

    let mut prefs = ClientPrefs::default();
    let mut pending_fbu: Option<bool> = None; // Some(incremental)
    let mut msg_kind = [0u8; 1];

    loop {
        if stop.is_cancelled() {
            break;
        }
        if let Some(incremental) = pending_fbu {
            // Send either immediately on full request or after a short pacing interval for
            // incremental updates so we don't spin CPU.
            let delay = if !incremental || !have_sent_first {
                Duration::ZERO
            } else {
                FRAME_INTERVAL
            };
            let ready = tokio::select! {
                () = stop.cancelled() => break,
                res = recv.read_exact(&mut msg_kind) => {
                    if res.is_err() {
                        break;
                    }
                    if handle_client_msg(
                        msg_kind[0],
                        &mut recv,
                        &mut prefs,
                        &mut pending_fbu,
                        cur_w,
                        cur_h,
                        &mut is_taken,
                        &mut on_input,
                    )
                    .await
                    .is_err()
                    {
                        break;
                    }
                    false
                }
                () = tokio::time::sleep(delay) => true,
            };
            if !ready || stop.is_cancelled() {
                continue;
            }
            let shot = tokio::select! {
                () = stop.cancelled() => break,
                res = capture() => match res {
                    Ok(s) => s,
                    Err(_) => {
                        tokio::select! {
                            () = stop.cancelled() => break,
                            () = tokio::time::sleep(Duration::from_millis(250)) => continue,
                        }
                    }
                }
            };
            let (nw, nh, rgb) = fit_stream(shot);
            if (nw, nh) != (cur_w, cur_h) {
                cur_w = nw;
                cur_h = nh;
                prev_rgb.clear();
                if prefs.desktop_size && send.write_all(&encode_desktop_size(nw, nh)).await.is_err()
                {
                    break;
                }
            }
            let rect = if !incremental || !have_sent_first || prev_rgb.is_empty() {
                Some((0, 0, cur_w, cur_h))
            } else {
                dirty_rect(&prev_rgb, &rgb, cur_w, cur_h)
            };
            if let Some(r) = rect
                && let Ok(frame) = encode_rect_update(&rgb, cur_w, r, &prefs)
            {
                if send.write_all(&frame).await.is_err() || send.flush().await.is_err() {
                    break;
                }
                prev_rgb = rgb;
                have_sent_first = true;
                pending_fbu = None;
            }
            // If incremental and unchanged, keep `pending_fbu = Some(true)` and recheck next tick.
        } else {
            tokio::select! {
                () = stop.cancelled() => break,
                res = recv.read_exact(&mut msg_kind) => {
                    if res.is_err() {
                        break;
                    }
                }
            }
            if stop.is_cancelled() {
                break;
            }
            if handle_client_msg(
                msg_kind[0],
                &mut recv,
                &mut prefs,
                &mut pending_fbu,
                cur_w,
                cur_h,
                &mut is_taken,
                &mut on_input,
            )
            .await
            .is_err()
            {
                break;
            }
        }
    }
    let _ = send.shutdown().await;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn handle_client_msg<R, FutIn, FIn, FTaken>(
    kind: u8,
    recv: &mut R,
    prefs: &mut ClientPrefs,
    pending_fbu: &mut Option<bool>,
    cur_w: u32,
    cur_h: u32,
    is_taken: &mut FTaken,
    on_input: &mut FIn,
) -> anyhow::Result<()>
where
    R: AsyncRead + Unpin + Send,
    FutIn: std::future::Future<Output = ()> + Send,
    FIn: FnMut(ViewerInput) -> FutIn + Send,
    FTaken: FnMut() -> bool + Send,
{
    match kind {
        0 => {
            // SetPixelFormat (19 remaining bytes).
            let mut b = [0u8; 19];
            recv.read_exact(&mut b).await?;
            prefs.bpp = b[3];
            prefs.red_shift = b[13];
            prefs.green_shift = b[14];
            prefs.blue_shift = b[15];
        }
        2 => {
            // SetEncodings: 1 pad + u16 count + count * i32.
            let mut hdr = [0u8; 3];
            recv.read_exact(&mut hdr).await?;
            let count = u16::from_be_bytes([hdr[1], hdr[2]]) as usize;
            anyhow::ensure!(count <= 256, "too many encodings: {count}");
            let mut encs = vec![0u8; count * 4];
            recv.read_exact(&mut encs).await?;
            prefs.use_tight = false;
            prefs.desktop_size = false;
            for c in encs.chunks_exact(4) {
                let code = i32::from_be_bytes([c[0], c[1], c[2], c[3]]);
                if code == ENC_TIGHT {
                    prefs.use_tight = true;
                } else if code == ENC_DESKTOP_SIZE {
                    prefs.desktop_size = true;
                } else if (ENC_QUALITY_MIN..=ENC_QUALITY_MAX).contains(&code) {
                    // Map noVNC qualityLevel 0..=9 to JPEG quality 30..=93.
                    let level = (code - ENC_QUALITY_MIN) as u8;
                    prefs.jpeg_quality = 30 + level * 7;
                }
            }
        }
        3 => {
            // FramebufferUpdateRequest (9 remaining bytes).
            let mut b = [0u8; 9];
            recv.read_exact(&mut b).await?;
            let inc = b[0] != 0;
            // A full (non-incremental) request overrides a pending incremental one.
            *pending_fbu = match *pending_fbu {
                Some(false) => Some(false),
                _ => Some(inc),
            };
        }
        4 => {
            // KeyEvent (7 remaining bytes).
            let mut b = [0u8; 7];
            recv.read_exact(&mut b).await?;
            if is_taken() {
                let down = b[0] != 0;
                let keysym = u32::from_be_bytes([b[3], b[4], b[5], b[6]]);
                on_input(ViewerInput::Key { keysym, down }).await;
            }
        }
        5 => {
            // PointerEvent (5 remaining bytes).
            let mut b = [0u8; 5];
            recv.read_exact(&mut b).await?;
            if is_taken() {
                let mask = b[0];
                let x = u16::from_be_bytes([b[1], b[2]]);
                let y = u16::from_be_bytes([b[3], b[4]]);
                let nx = f64::from(x) / f64::from(cur_w.max(1));
                let ny = f64::from(y) / f64::from(cur_h.max(1));
                on_input(ViewerInput::Pointer { nx, ny, mask }).await;
            }
        }
        6 => {
            // ClientCutText (7 header bytes + len).
            let mut hdr = [0u8; 7];
            recv.read_exact(&mut hdr).await?;
            let raw_len = i32::from_be_bytes([hdr[3], hdr[4], hdr[5], hdr[6]]);
            let len = raw_len.unsigned_abs() as usize;
            anyhow::ensure!(len <= 4 << 20, "clipboard too large");
            let mut text = vec![0u8; len];
            recv.read_exact(&mut text).await?;
            if raw_len >= 0 && is_taken() {
                on_input(ViewerInput::Clipboard(
                    String::from_utf8_lossy(&text).into_owned(),
                ))
                .await;
            }
        }
        150 => {
            // EnableContinuousUpdates (9 bytes) - ignore cleanly.
            let mut b = [0u8; 9];
            recv.read_exact(&mut b).await?;
        }
        248 => {
            // ClientFence: 3 pad + 4 flags + 1 len + len bytes.
            let mut hdr = [0u8; 8];
            recv.read_exact(&mut hdr).await?;
            let mut skip = vec![0u8; hdr[7] as usize];
            recv.read_exact(&mut skip).await?;
        }
        251 => {
            // SetDesktopSize: 1 pad + 2 w + 2 h + 1 count + 1 pad + count * 16.
            let mut hdr = [0u8; 7];
            recv.read_exact(&mut hdr).await?;
            let mut skip = vec![0u8; hdr[5] as usize * 16];
            recv.read_exact(&mut skip).await?;
        }
        255 => {
            // QEMU extended message.
            let mut sub = [0u8; 1];
            recv.read_exact(&mut sub).await?;
            match sub[0] {
                0 => {
                    let mut b = [0u8; 10];
                    recv.read_exact(&mut b).await?;
                }
                1 => {
                    let mut op = [0u8; 2];
                    recv.read_exact(&mut op).await?;
                    if u16::from_be_bytes(op) == 2 {
                        let mut b = [0u8; 6];
                        recv.read_exact(&mut b).await?;
                    }
                }
                s => anyhow::bail!("unsupported QEMU message {s}"),
            }
        }
        other => anyhow::bail!("unsupported RFB client message {other}"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tight_compact_length_encodes_all_tiers() {
        let mut out = vec![];
        write_tight_len(&mut out, 42);
        assert_eq!(out, [42]);

        out.clear();
        write_tight_len(&mut out, 300);
        // 300 = (44) | (2 << 7) -> [44 | 0x80, 2]
        assert_eq!(out, [0xac, 0x02]);

        out.clear();
        write_tight_len(&mut out, 20_000);
        // 20000 = 0x4e20: low7 = 0x20, mid7 = 0x1c, high = 0x01
        assert_eq!(out, [0x20 | 0x80, 0x1c | 0x80, 0x01]);
    }

    #[test]
    fn dirty_rect_detects_identical_and_localized_changes() {
        let (w, h) = (256u32, 128u32);
        let a = vec![10u8; (w * h * 3) as usize];
        let mut b = a.clone();
        assert_eq!(dirty_rect(&a, &b, w, h), None);

        // Mutate a single pixel at (130, 70) -> tile (128..192, 64..128).
        let idx = (70 * w as usize + 130) * 3;
        b[idx] = 250;
        assert_eq!(dirty_rect(&a, &b, w, h), Some((128, 64, 64, 64)));
    }

    #[tokio::test]
    async fn rfb_server_completes_handshake_and_sends_tight_jpeg_frame() {
        let (mut client, server) = tokio::io::duplex(256 * 1024);
        let (sr, sw) = tokio::io::split(server);
        let srv = tokio::spawn(async move {
            serve(
                sw,
                sr,
                "Host test",
                CancellationToken::new(),
                || async { Ok(Shot::from_rgb(128, 64, vec![90u8; 128 * 64 * 3])) },
                || false,
                |_| async {},
            )
            .await
        });

        let mut ver = [0u8; 12];
        client.read_exact(&mut ver).await.unwrap();
        assert_eq!(&ver, b"RFB 003.008\n");
        client.write_all(b"RFB 003.008\n").await.unwrap();

        let mut sec_types = [0u8; 2];
        client.read_exact(&mut sec_types).await.unwrap();
        assert_eq!(sec_types, [1, 1]);
        client.write_all(&[1]).await.unwrap();

        let mut sec_res = [0u8; 4];
        client.read_exact(&mut sec_res).await.unwrap();
        assert_eq!(sec_res, [0, 0, 0, 0]);
        client.write_all(&[1]).await.unwrap(); // ClientInit shared

        let mut init_hdr = [0u8; 24];
        client.read_exact(&mut init_hdr).await.unwrap();
        assert_eq!(u16::from_be_bytes([init_hdr[0], init_hdr[1]]), 128);
        assert_eq!(u16::from_be_bytes([init_hdr[2], init_hdr[3]]), 64);
        let name_len = u32::from_be_bytes([init_hdr[20], init_hdr[21], init_hdr[22], init_hdr[23]]);
        let mut name = vec![0u8; name_len as usize];
        client.read_exact(&mut name).await.unwrap();
        assert_eq!(&name, b"Host test");

        // Negotiate Tight + quality level 6 (-26).
        let mut set_enc = vec![2u8, 0, 0, 2];
        set_enc.extend_from_slice(&ENC_TIGHT.to_be_bytes());
        set_enc.extend_from_slice(&(-26i32).to_be_bytes());
        client.write_all(&set_enc).await.unwrap();

        // Request full framebuffer update.
        let fbu = [3u8, 0, 0, 0, 0, 0, 0, 128, 0, 64];
        client.write_all(&fbu).await.unwrap();

        let mut fbu_hdr = [0u8; 16];
        client.read_exact(&mut fbu_hdr).await.unwrap();
        assert_eq!(fbu_hdr[0], 0); // FramebufferUpdate
        assert_eq!(u16::from_be_bytes([fbu_hdr[2], fbu_hdr[3]]), 1);
        assert_eq!(
            i32::from_be_bytes([fbu_hdr[12], fbu_hdr[13], fbu_hdr[14], fbu_hdr[15]]),
            ENC_TIGHT
        );
        let mut ctrl = [0u8; 1];
        client.read_exact(&mut ctrl).await.unwrap();
        assert_eq!(ctrl[0], 0x90); // Tight JPEG

        drop(client);
        let _ = srv.await;
    }

    #[tokio::test]
    async fn rfb_server_terminates_promptly_when_stopped() {
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let (sr, sw) = tokio::io::split(server);
        let stop = CancellationToken::new();
        let srv_stop = stop.clone();
        let srv = tokio::spawn(async move {
            serve(
                sw,
                sr,
                "Stop test",
                srv_stop,
                || async { Ok(Shot::from_rgb(64, 64, vec![10u8; 64 * 64 * 3])) },
                || true,
                |_| async {},
            )
            .await
        });

        let mut ver = [0u8; 12];
        client.read_exact(&mut ver).await.unwrap();
        client.write_all(b"RFB 003.008\n").await.unwrap();
        let mut sec = [0u8; 2];
        client.read_exact(&mut sec).await.unwrap();
        client.write_all(&[1]).await.unwrap();
        let mut ok = [0u8; 4];
        client.read_exact(&mut ok).await.unwrap();
        client.write_all(&[1]).await.unwrap();
        let mut init = [0u8; 24];
        client.read_exact(&mut init).await.unwrap();
        let nlen = u32::from_be_bytes([init[20], init[21], init[22], init[23]]) as usize;
        let mut name = vec![0u8; nlen];
        client.read_exact(&mut name).await.unwrap();

        // Request an incremental update so the server enters the active frame loop.
        client
            .write_all(&[3u8, 1, 0, 0, 0, 0, 0, 64, 0, 64])
            .await
            .unwrap();
        // Cancel stop token: server must exit promptly and close the stream without waiting on client.
        stop.cancel();
        tokio::time::timeout(Duration::from_secs(2), srv)
            .await
            .expect("rfb_server must stop promptly on cancellation")
            .unwrap()
            .unwrap();
        let mut tail = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(1), client.read_to_end(&mut tail)).await;
    }
}
