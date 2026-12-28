//! Chat-scoped ad-hoc background commands (`bg_start`, `bg_output`, `bg_input`, `bg_stop`).
//!
//! Kept in memory on the node that runs the chat and reported to the Hub as a per-chat list
//! (`DaemonEvent::BgCommands` -> `ServerEvent::BgCommandsChanged` / `BlockDetail::bg_commands`).

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum BgStatus {
    Running,
    Exited,
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct BgCommand {
    /// Per-chat ID (e.g. `"bg-1"`).
    pub id: String,
    pub command: String,
    /// Workspace-relative directory (empty when running in the workspace root).
    #[serde(default)]
    pub cwd: String,
    pub status: BgStatus,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub signal: Option<i32>,
    #[specta(type = specta_typescript::Number)]
    pub started_at: i64,
    #[serde(default)]
    #[specta(type = Option<specta_typescript::Number>)]
    pub ended_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct BgOutputResponse {
    pub id: String,
    pub output: String,
}
