//! Terminals: shells on a branch's folder on one node, not on a chat.
//!
//! A terminal belongs to a place, `(project, branch, node)`, and has an id ([`TerminalId`]); a place
//! may have several. Only the node that has the branch (`branch_leases.holder_node_id`) has its
//! folder, so a terminal opens there: asking for another node moves the branch first, like an
//! application does (`branch_elsewhere` without `move_branch`). The node makes the folder ready as
//! for a chat (the Hub's Git, uncommitted work from the snapshot), prepares its Nix environment and
//! `setup_cmd` (shown in the terminal while it waits), then starts the user's shell there.
//!
//! On the node a terminal is owned like a chat is ([`TerminalId::owner`]): it has its own port block
//! (`$TURNOUT_PORT_RANGE_START`–`$TURNOUT_PORT_RANGE_END`) and process group, so what listens in it is found and reported as its ports, can be
//! stopped, and is reached through previews. Its output is kept in a ring (`TURNOUT_PTY_RING_BYTES`)
//! that is replayed whenever somebody attaches (`StreamHeader::Pty`). Terminals live in memory: a
//! shell ends with its daemon, and when its branch leaves the node.

use crate::{
    ids::{NodeId, ProjectId, TerminalId},
    ports::ChatPorts,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum TerminalState {
    /// The folder's environment or setup is being made; what that says is in the terminal.
    Preparing,
    Running,
    /// The shell ended (or never started: `reason`).
    Exited,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct Terminal {
    pub id: TerminalId,
    pub project_id: ProjectId,
    pub branch: String,
    /// The node it runs on (the Hub says it, from the connection).
    pub node_id: NodeId,
    /// 1, 2, …: the lowest one free among the place's terminals when it was opened.
    pub number: u32,
    /// The program, e.g. `/bin/zsh`.
    pub shell: String,
    pub state: TerminalState,
    pub exit_code: Option<i32>,
    /// Why it ended when the shell didn't end by itself, or why it never started.
    pub reason: Option<String>,
    #[specta(type = specta_typescript::Number)]
    pub started_at: i64,
    #[specta(type = Option<specta_typescript::Number>)]
    pub ended_at: Option<i64>,
    /// Its port block and what listens in it. Filled in by the Hub; a node leaves it out.
    pub ports: Option<ChatPorts>,
}

/// `POST /projects/{id}/terminals`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct OpenTerminalRequest {
    pub branch: String,
    /// The node to open it on. `None`: where the branch is, else any computer that is up.
    pub node_id: Option<NodeId>,
    /// The branch is on another node and may move there: what runs on the old node (terminals,
    /// applications) is stopped, the branch is handed over. Without it that is `branch_elsewhere`.
    pub move_branch: bool,
}

/// `GET /projects/{id}/terminals?branch=`: a branch's terminals and where it is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct BranchTerminals {
    pub branch: String,
    /// The node that has the branch's folder, if one does.
    pub node_id: Option<NodeId>,
    /// Why the branch can't go to another node right now (a chat works on it, somebody edits it).
    pub busy: Option<String>,
    /// Oldest first.
    pub terminals: Vec<Terminal>,
}

/// `HubRequest::OpenTerminal`: what a node needs to open a shell on a branch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpenTerminalSpec {
    pub project: crate::model::Project,
    pub branch: String,
    pub lease_epoch: i64,
    /// Hydrate this before opening (the branch comes from another node, or has no folder here).
    pub restore_snapshot: Option<crate::cas::CasManifest>,
}

/// Terminals one node keeps that have ended (the oldest ended one goes first).
pub const ENDED_KEPT: usize = 20;

/// The lowest number not in `taken` (1-based).
pub fn free_number(taken: impl IntoIterator<Item = u32>) -> u32 {
    let taken: std::collections::BTreeSet<u32> = taken.into_iter().collect();
    (1..).find(|n| !taken.contains(n)).unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_fill_the_first_gap() {
        assert_eq!(free_number([]), 1);
        assert_eq!(free_number([1, 2]), 3);
        assert_eq!(free_number([2, 3]), 1);
        assert_eq!(free_number([1, 3]), 2);
    }
}
