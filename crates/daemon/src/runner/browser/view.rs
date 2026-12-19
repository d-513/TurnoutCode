//! The user's view of a chat's browser: a Hub-opened `StreamHeader::Browser` stream. The node
//! writes [`BrowserOut`] frames (state first, then screencast JPEGs while anyone watches) and reads
//! `Json<BrowserIn>`: take over, give back, and while taken over pointer, wheel, keys and text.

use super::{Browser, Browsers};
use serde_json::json;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::broadcast;
use turnout_protocol::{
    browser::{BrowserIn, BrowserOut, KeyKind, PointerKind},
    framing::{read_frame, write_frame},
    ids::BlockId,
    rpc::Json,
};

impl Browsers {
    /// Serve one viewer until either side ends.
    pub async fn view<W, R>(&self, chat: BlockId, mut send: W, mut recv: R) -> anyhow::Result<()>
    where
        W: AsyncWrite + Unpin + Send,
        R: AsyncRead + Unpin + Send,
    {
        let Some(b) = self.get(chat) else {
            write_frame(&mut send, &BrowserOut::Closed).await?;
            let _ = tokio::io::AsyncWriteExt::shutdown(&mut send).await;
            return Ok(());
        };
        let mut out = b.out.subscribe();
        write_frame(&mut send, &BrowserOut::State(b.state())).await?;
        let _watching = Watching::start(&b).await;
        let writer = async {
            loop {
                match out.recv().await {
                    Ok(o) => {
                        let end = o == BrowserOut::Closed;
                        write_frame(&mut send, &o).await?;
                        if end {
                            let _ = tokio::io::AsyncWriteExt::shutdown(&mut send).await;
                            return anyhow::Ok(());
                        }
                    }
                    // A slow viewer misses frames, not the end.
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return Ok(()),
                }
            }
        };
        let reader = async {
            loop {
                let Json(msg): Json<BrowserIn> = match read_frame(&mut recv).await {
                    Ok(m) => m,
                    Err(_) => return anyhow::Ok(()),
                };
                if let Err(e) = b.input(msg).await {
                    tracing::debug!(error = %e, "browser input");
                }
            }
        };
        tokio::select! {
            r = writer => r,
            r = reader => r,
        }
    }
}

/// One viewer: frames flow while there is at least one.
struct Watching(Arc<Browser>);

impl Watching {
    async fn start(b: &Arc<Browser>) -> Self {
        let first = {
            let mut v = b.viewers.lock().unwrap();
            *v += 1;
            *v == 1
        };
        if first {
            b.screencast(true).await;
        }
        Self(b.clone())
    }
}

impl Drop for Watching {
    fn drop(&mut self) {
        let last = {
            let mut v = self.0.viewers.lock().unwrap();
            *v = v.saturating_sub(1);
            *v == 0
        };
        if last {
            let b = self.0.clone();
            tokio::spawn(async move {
                b.screencast(false).await;
                // Nobody can give it back any more.
                b.set_taken(false).await;
                b.touch();
            });
        }
    }
}

impl Browser {
    /// What the viewer sent. Input counts only while the user has taken over.
    async fn input(&self, msg: BrowserIn) -> anyhow::Result<()> {
        match msg {
            BrowserIn::Take | BrowserIn::GiveBack => {
                self.set_taken(msg == BrowserIn::Take).await;
                return Ok(());
            }
            _ if !self.is_taken() => return Ok(()),
            _ => {}
        }
        self.touch();
        match msg {
            BrowserIn::Pointer {
                kind,
                x,
                y,
                button,
                clicks,
                modifiers,
            } => {
                let kind = match kind {
                    PointerKind::Down => "mousePressed",
                    PointerKind::Up => "mouseReleased",
                    PointerKind::Move => "mouseMoved",
                };
                let button = match button.as_str() {
                    b @ ("left" | "middle" | "right") => b,
                    _ => "none",
                };
                self.call(
                    "Input.dispatchMouseEvent",
                    json!({"type": kind, "x": x, "y": y, "button": button, "clickCount": clicks, "modifiers": modifiers}),
                )
                .await?;
            }
            BrowserIn::Wheel { x, y, dx, dy } => {
                self.call(
                    "Input.dispatchMouseEvent",
                    json!({"type": "mouseWheel", "x": x, "y": y, "deltaX": dx, "deltaY": dy}),
                )
                .await?;
            }
            BrowserIn::Key {
                kind,
                key,
                code,
                modifiers,
            } => {
                let mods = i64::from(modifiers);
                let known = super::tools::key_info(&key);
                let kc = known.as_ref().map_or(0, |k| k.2);
                let text = known.and_then(|k| k.3).filter(|_| mods & 7 == 0);
                let kind = match (kind, &text) {
                    (KeyKind::Down, Some(_)) => "keyDown",
                    (KeyKind::Down, None) => "rawKeyDown",
                    (KeyKind::Up, _) => "keyUp",
                };
                let mut p = json!({"type": kind, "key": key, "code": code, "windowsVirtualKeyCode": kc, "modifiers": mods});
                if let (Some(t), "keyDown") = (text, kind) {
                    p["text"] = t.into();
                }
                self.call("Input.dispatchKeyEvent", p).await?;
            }
            BrowserIn::Text { text } => {
                self.call("Input.insertText", json!({"text": text})).await?;
            }
            BrowserIn::Take | BrowserIn::GiveBack => {}
        }
        Ok(())
    }
}
