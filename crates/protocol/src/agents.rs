//! Chats started by chats: subagents, detached chats and the limits that keep them in check.
//! The tools agents use are in `daemon/src/runner/agents.rs`, the rules in
//! `hub/src/scheduler/agents.rs`.

use serde::{Deserialize, Serialize};

/// Limits for chats that agents start. In the Hub's settings (`GET`/`PATCH /settings`); the
/// Hub enforces them, and an agent that hits one is told which and not to retry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct AgentLimits {
    /// How deep chats started by chats go: the user's chat is 0, what it starts is 1.
    pub max_depth: u32,
    /// Subagents of one chat that are working or waiting to at the same time.
    pub max_running_per_chat: u32,
    /// Chats that agents started in one family (the user's chat at the top and all that came
    /// from it), working or not, not counting those that were stopped.
    pub max_per_family: u32,
    /// Turns that agents started (a subagent, a message that wakes a chat) in one family since
    /// the user last wrote in it. Then the family pauses until the user says it may go on.
    pub max_agent_turns: u32,
}

impl Default for AgentLimits {
    fn default() -> Self {
        Self {
            max_depth: 3,
            max_running_per_chat: 10,
            max_per_family: 40,
            max_agent_turns: 200,
        }
    }
}

impl AgentLimits {
    pub const MAX: u32 = 10_000;

    pub fn valid(&self) -> bool {
        [
            self.max_depth,
            self.max_running_per_chat,
            self.max_per_family,
            self.max_agent_turns,
        ]
        .iter()
        .all(|n| (1..=Self::MAX).contains(n))
    }
}
