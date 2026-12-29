//! Hub -> UI realtime events over `GET /api/v1/ws` (JSON text frames, tagged by `type`).

use crate::{
    ids::{BlockId, NodeId, ProjectId, SessionEventId},
    model::{Block, BranchLease, Node, PullRequest, SessionEvent},
};
use serde::{Deserialize, Serialize};

/// What an agent is producing right now, before it is a [`SessionEvent`]. Never stored: the Hub
/// keeps it in memory until the event it becomes arrives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum LivePart {
    /// Message being written; `id` is that of its future `agent_msg` event.
    Text,
    /// Thinking out loud. Gone as soon as anything else comes.
    Thought,
    /// Command or file of a tool call being written; `id` is the `tool_call_id`, as below.
    ToolInput,
    /// What a tool prints while it runs, or the file content the agent is writing.
    ToolOutput,
    /// What the repo's check prints while it runs; `id` is the `check_id`. It runs after the
    /// turn, so it outlives the agent's work, until its `check` event ends it.
    Check,
    /// What a command the agent sent to the background prints; `id` is its `tool_call_id`. It
    /// outlives the turn, until the call's `completed` event ends it.
    Background,
}

/// The next piece of a live text.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct LiveChunk {
    pub block_id: BlockId,
    pub id: String,
    pub part: LivePart,
    /// Length of the text before this piece, in UTF-16 units (JavaScript's `length`).
    pub at: u32,
    pub text: String,
    /// The session of one of the agent's own subagents that this text is from ([`crate::model::SessionPayload::Subagent`]);
    /// `None`: the chat's agent.
    pub subagent: Option<String>,
}

/// A live text so far.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct LiveItem {
    pub id: String,
    pub part: LivePart,
    pub text: String,
    pub subagent: Option<String>,
}

pub fn utf16_len(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerEvent {
    /// First frame after connect.
    Hello {
        hub_version: String,
    },
    BlockUpserted {
        block: Block,
    },
    BlockDeleted {
        block_id: BlockId,
    },
    /// A chat's ports changed ([`crate::ports::ChatPorts`]); `None` = none.
    PortsChanged {
        block_id: BlockId,
        ports: Option<crate::ports::ChatPorts>,
    },
    /// A chat's ad-hoc background commands changed ([`crate::bg::BgCommand`]).
    BgCommandsChanged {
        block_id: BlockId,
        commands: Vec<crate::bg::BgCommand>,
    },
    /// A run of a command changed (started, ended, ports found): the whole run ([`crate::apps`]).
    AppChanged {
        run: crate::apps::AppRun,
    },
    /// A run is gone: forgotten by the user, or its node disconnected.
    AppRemoved {
        project_id: ProjectId,
        run_id: crate::ids::RunId,
    },
    /// A terminal opened or changed (running, ended, ports found): the whole terminal.
    TerminalChanged {
        terminal: crate::terminals::Terminal,
    },
    /// A terminal is gone: closed, its branch left its node, or its node disconnected.
    TerminalRemoved {
        project_id: ProjectId,
        terminal_id: crate::ids::TerminalId,
    },
    /// What a run wrote, from `offset` (UTF-16 units of all it wrote). A client that has less
    /// than `offset` reloads `GET /apps/runs/{id}/output`.
    AppOutput {
        run_id: crate::ids::RunId,
        #[specta(type = specta_typescript::Number)]
        offset: u64,
        text: String,
    },
    /// A chat's screen started, changed (windows, size, taken over) or closed (`None`).
    DesktopChanged {
        block_id: BlockId,
        state: Option<crate::desktop::DesktopState>,
    },
    /// A chat's browser opened, changed page, was taken over or closed (`None`).
    BrowserChanged {
        block_id: BlockId,
        state: Option<crate::browser::BrowserState>,
    },
    SessionEventAppended {
        event: SessionEvent,
    },
    /// The user went back: these are no longer part of the chat.
    SessionRewound {
        block_id: BlockId,
        removed: Vec<SessionEventId>,
    },
    PinsChanged {
        block_id: BlockId,
        pins: Vec<SessionEventId>,
    },
    Live {
        chunk: LiveChunk,
    },
    LeaseChanged {
        lease: BranchLease,
    },
    /// A node reported what of a branch's folder the Hub does not have yet, or the progress of a sync.
    SyncChanged {
        project_id: ProjectId,
        view: crate::sync::BranchSyncView,
    },
    NodeUpserted {
        node: Node,
    },
    NodeRemoved {
        node_id: NodeId,
    },
    /// Sandbox backends were added, changed or removed: reload `GET /sandbox-backends`
    /// (built-in ones also change with `NodeUpserted`).
    SandboxBackendsChanged,
    /// What an agent offers as slash commands changed on a node: reload `GET /agent-commands`.
    AgentCommandsChanged {
        node_id: NodeId,
        harness: crate::model::HarnessKind,
    },
    PrUpdated {
        pr: PullRequest,
    },
    /// Commit-level CI/CD status changed for one or more commits of a project.
    CommitCiUpdated {
        project_id: ProjectId,
        updates: Vec<crate::api::CommitCiUpdate>,
    },
    /// Upstream fetch moved `origin/<branch>`; lanes should refresh behind/ahead counts.
    OriginUpdated {
        project_id: ProjectId,
        branch: String,
        head: String,
    },
    /// Branches appeared, vanished or moved, or uncommitted work changed: reload the graph.
    BranchesChanged {
        project_id: ProjectId,
    },
    /// Files of a project's artifacts were written, moved or deleted.
    ArtifactsChanged {
        project_id: ProjectId,
        #[specta(type = specta_typescript::Number)]
        version: i64,
        paths: Vec<String>,
    },
    /// A dashboard's files, mode or state changed, it appeared or is gone (`data: false`), or a call
    /// changed its data (`data: true`).
    DashboardChanged {
        project_id: ProjectId,
        name: String,
        data: bool,
    },
    /// A project's Code Graph status, config, or indexing progress changed.
    CodeGraphChanged {
        status: crate::codegraph::CodeGraphStatus,
    },
    /// Generic toast-level notice.
    Notice {
        level: NoticeLevel,
        message: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel {
    Info,
    Warn,
    Error,
}
