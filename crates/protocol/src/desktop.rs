//! Computer use (`docs/Computer_Use.md`): mutually exclusive desktop CUA modes per chat.
//!
//! - [`DesktopMode::Off`]: no `desktop_*` tools; host display variables are stripped.
//! - [`DesktopMode::Isolated`]: private headless Sway Wayland screen per chat (Linux & Linux
//!   sandboxes), relayed via `wayvnc` over [`crate::rpc::StreamHeader::Vnc`].
//! - [`DesktopMode::Host`]: controls the user's actual desktop session (Linux X11/Wayland and
//!   macOS Aqua), one chat at a time, with emergency-stop / pause via `taken_over` and live
//!   viewing over [`crate::rpc::StreamHeader::Vnc`].

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// Mutually exclusive desktop CUA mode for a chat or project default.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type,
)]
#[serde(rename_all = "snake_case")]
pub enum DesktopMode {
    /// Disabled: no `desktop_*` tools, host display variables stripped.
    #[default]
    Off,
    /// Private headless Sway virtual screen isolated per chat (Linux & Linux sandboxes).
    Isolated,
    /// User's real desktop session on the node (Linux X11/Wayland & macOS Aqua).
    Host,
}

impl DesktopMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Isolated => "isolated",
            Self::Host => "host",
        }
    }

    pub const fn is_enabled(self) -> bool {
        !matches!(self, Self::Off)
    }
}

impl fmt::Display for DesktopMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DesktopMode {
    type Err = crate::model::ParseEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "off" => Ok(Self::Off),
            "isolated" => Ok(Self::Isolated),
            "host" => Ok(Self::Host),
            other => Err(crate::model::ParseEnumError {
                kind: "DesktopMode",
                value: other.to_owned(),
            }),
        }
    }
}

/// What the chat's screen shows now. `None` where an `Option<DesktopState>` is = no screen.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct DesktopState {
    /// Which desktop mode owns this screen (`isolated` or `host`).
    #[serde(default)]
    pub mode: DesktopMode,
    pub width: u32,
    pub height: u32,
    pub scale: u32,
    /// Its windows, topmost last.
    pub windows: Vec<DesktopWindow>,
    /// Isolated: the user has taken over mouse/keyboard (agent waits).
    /// Host: agent paused / emergency stop (agent input blocked while user keeps control).
    pub taken_over: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct DesktopWindow {
    /// Window identifier (Sway container id, X11 window id, Hyprland handle, or macOS CGWindowID).
    #[specta(type = specta_typescript::Number)]
    pub id: i64,
    /// Wayland `app_id`, X11 class, or macOS app name.
    pub app: String,
    pub title: String,
    pub focused: bool,
}

/// `POST /blocks/{id}/desktop/take`: take the screen over (`true`) / pause host CUA, or give it
/// back / resume. Answer: [`DesktopState`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct DesktopTakeRequest {
    pub taken: bool,
    /// Focus this window too (the panel's window list).
    #[serde(default)]
    #[specta(type = Option<specta_typescript::Number>)]
    pub focus: Option<i64>,
}

/// One permission or capability check for Host Session CUA.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct DesktopPermission {
    pub name: String,
    pub granted: bool,
    pub detail: String,
}

/// Structured availability of Host / User Session CUA on a node.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct HostDesktopStatusInfo {
    /// True when capture and input control are both ready on this host session.
    pub available: bool,
    /// `"macos"`, `"linux_wayland"`, `"linux_x11"`, or `"none"`.
    pub backend: String,
    /// Short one-line label for Settings & Capabilities.
    pub summary: String,
    /// Clear explanation of what works here or which permission / tool is missing.
    pub detail: String,
    /// Individual permission / tool checks (e.g. macOS Accessibility & Screen Recording,
    /// Linux display session, capture backend, input backend, AT-SPI2).
    #[serde(default)]
    pub permissions: Vec<DesktopPermission>,
}

/// Structured availability of computer use (isolated virtual screen + host user session) on a
/// node (`Settings → This computer` and remote node configuration).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct DesktopStatusInfo {
    /// Isolated virtual screen (Sway) availability.
    pub available: bool,
    /// `"sway"` or `"none"`.
    pub backend: String,
    /// Short one-line label for isolated virtual screens.
    pub summary: String,
    /// Clear explanation of how isolated screens work here or what is needed.
    pub detail: String,
    /// Host / user-session CUA availability and permission status.
    #[serde(default)]
    pub host: HostDesktopStatusInfo,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_mode_roundtrip() {
        for mode in [DesktopMode::Off, DesktopMode::Isolated, DesktopMode::Host] {
            assert_eq!(mode.as_str().parse::<DesktopMode>().unwrap(), mode);
            let json = serde_json::to_string(&mode).unwrap();
            assert_eq!(serde_json::from_str::<DesktopMode>(&json).unwrap(), mode);
        }
        assert!(!DesktopMode::Off.is_enabled());
        assert!(DesktopMode::Isolated.is_enabled());
        assert!(DesktopMode::Host.is_enabled());
        assert!("invalid".parse::<DesktopMode>().is_err());
    }
}
