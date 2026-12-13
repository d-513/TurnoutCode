//! Hub -> UI realtime events over `GET /api/v1/ws` (JSON text frames, tagged by `type`).

use crate::{
    ids::{BlockId, NodeId, ProjectId},
    model::{Block, BranchLease, GithubPr, Node, SessionEvent},
};
use serde::{Deserialize, Serialize};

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
    SessionEventAppended {
        event: SessionEvent,
    },
    LeaseChanged {
        lease: BranchLease,
    },
    NodeUpserted {
        node: Node,
    },
    NodeRemoved {
        node_id: NodeId,
    },
    PrUpdated {
        pr: GithubPr,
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
