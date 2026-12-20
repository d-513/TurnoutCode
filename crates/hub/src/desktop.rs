//! What each chat's screen shows now (`docs/Computer_Use.md`): size, windows, taken over. Memory
//! only, from the node that holds the chat; it resends them when it connects.

pub type Desktops = crate::browser::Shown<turnout_protocol::desktop::DesktopState>;
