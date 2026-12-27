//! A chat's screen (`docs/Computer_Use.md`): a private headless Wayland desktop on its node that
//! the agent drives with the `desktop_*` tools and the user watches.
//!
//! The user's view is RFB (VNC): `GET /blocks/{id}/vnc` (WebSocket, noVNC) -> Hub ->
//! [`crate::rpc::StreamHeader::Vnc`] -> node, which relays to the screen's own wayvnc and lets
//! keys, pointer and clipboard through only while the user has taken over
//! (`POST /blocks/{id}/desktop/take` -> [`crate::rpc::HubRequest::DesktopTake`]).

use serde::{Deserialize, Serialize};

/// What the chat's screen shows now. `None` where an `Option<DesktopState>` is = no screen.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct DesktopState {
    pub width: u32,
    pub height: u32,
    pub scale: u32,
    /// Its windows, topmost last.
    pub windows: Vec<DesktopWindow>,
    /// The user has taken over: the agent's input waits.
    pub taken_over: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct DesktopWindow {
    /// Sway's container id (what `desktop_window` and the panel's focus use).
    #[specta(type = specta_typescript::Number)]
    pub id: i64,
    /// Wayland `app_id`, or the X11 class.
    pub app: String,
    pub title: String,
    pub focused: bool,
}

/// `POST /blocks/{id}/desktop/take`: take the screen over (`true`) or give it back. Answer:
/// [`DesktopState`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct DesktopTakeRequest {
    pub taken: bool,
    /// Focus this window too (the panel's window list).
    #[serde(default)]
    #[specta(type = Option<specta_typescript::Number>)]
    pub focus: Option<i64>,
}

/// Structured availability of isolated virtual screens on a node (`Settings → This computer`
/// and remote node configuration).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct DesktopStatusInfo {
    pub available: bool,
    /// `"sway"` or `"none"`.
    pub backend: String,
    /// Short one-line label for Settings.
    pub summary: String,
    /// Clear explanation of how it works here or what is needed.
    pub detail: String,
}
