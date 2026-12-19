//! A chat's browser (`docs/Browser.md`): what the user can see of it and send to it.
//!
//! The node runs one headless Chromium per chat and drives it for the agent. The user watches it
//! through `GET /blocks/{id}/browser` (WebSocket) -> Hub -> [`crate::rpc::StreamHeader::Browser`]
//! -> node. On that iroh stream both directions are [`crate::framing`] frames: the node writes
//! [`BrowserOut`], the Hub writes `rpc::Json<BrowserIn>` (it is internally tagged). The Hub turns `BrowserOut::Frame` into a binary
//! WebSocket message (the JPEG bytes) and everything else into text JSON (`BrowserViewMsg`), and
//! text JSON from the page into [`BrowserIn`].

use serde::{Deserialize, Serialize};

/// What the chat's browser shows now. `None` where an `Option<BrowserState>` is = no browser open.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct BrowserState {
    pub url: String,
    pub title: String,
    /// The user has taken over: the agent's browser tools wait.
    pub taken_over: bool,
}

/// Node -> Hub on a browser stream.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum BrowserOut {
    /// One screencast frame (JPEG). Sent only while a viewer is attached.
    Frame {
        jpeg: Vec<u8>,
        width: u32,
        height: u32,
    },
    State(BrowserState),
    /// The browser closed; the stream ends after this.
    Closed,
}

/// Text messages from the Hub to the page (JSON). Frames go as binary messages.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BrowserViewMsg {
    /// Size of the frames that follow, in CSS pixels of the page.
    Size {
        width: u32,
        height: u32,
    },
    State {
        state: BrowserState,
    },
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum PointerKind {
    Down,
    Up,
    Move,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum KeyKind {
    Down,
    Up,
}

/// Page -> Hub (text JSON) -> node (postcard). Coordinates are in the frame's pixels. Input is only
/// acted on while the user has taken over. `modifiers`: CDP bits (1 Alt, 2 Ctrl, 4 Meta, 8 Shift).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BrowserIn {
    Take,
    GiveBack,
    Pointer {
        kind: PointerKind,
        x: f64,
        y: f64,
        /// `left` | `middle` | `right` | `none`
        button: String,
        clicks: u32,
        modifiers: u32,
    },
    Wheel {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
    },
    Key {
        kind: KeyKind,
        /// DOM `KeyboardEvent.key`
        key: String,
        /// DOM `KeyboardEvent.code`
        code: String,
        modifiers: u32,
    },
    /// Text typed (IME, paste): `Input.insertText`.
    Text {
        text: String,
    },
}
