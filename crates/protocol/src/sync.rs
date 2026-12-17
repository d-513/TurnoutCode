//! What of a branch's folder the Hub does not have yet, and the sync that is bringing it there.
//!
//! A node tracks it per branch folder it holds and reports it as [`crate::rpc::DaemonEvent::Sync`];
//! the Hub keeps the latest report in memory (never in the DB) and serves it as
//! [`BranchSyncView`] (`GET /projects/{id}/branch-sync`, `ServerEvent::SyncChanged`).
//! Sync here is node folder <-> Hub (Git over iroh + CAS snapshots), not pushing to origin.

use crate::ids::{NodeId, ProjectId};
use serde::{Deserialize, Serialize};

/// When nodes sync their folders to the Hub by themselves. A Hub setting for every node.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum SyncMode {
    /// Watch the folders and sync a moment after every change.
    #[default]
    Automatic,
    /// Only when the user presses Sync, and when Turnout needs the Hub to have it (moving a chat,
    /// merging, committing, editing, checks).
    Manual,
}

impl SyncMode {
    pub fn as_str(self) -> &'static str {
        match self {
            SyncMode::Automatic => "automatic",
            SyncMode::Manual => "manual",
        }
    }
}

impl std::str::FromStr for SyncMode {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "automatic" => Ok(SyncMode::Automatic),
            "manual" => Ok(SyncMode::Manual),
            other => Err(format!("unknown sync mode {other:?}")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
}

/// A file whose current state the Hub does not have.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct ChangedFile {
    pub path: String,
    pub kind: ChangeKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum SyncPhase {
    /// Looking at what changed.
    Snapshot,
    /// Pushing commits to the Hub (Git).
    Pushing,
    /// Sending the files that changed (BLAKE3 blobs).
    Uploading,
    /// Telling the Hub which snapshot is the latest.
    Committing,
    Done,
    Failed,
}

/// A sync that is running, or the last one that ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct SyncProgress {
    pub phase: SyncPhase,
    #[specta(type = specta_typescript::Number)]
    pub blobs_done: u64,
    #[specta(type = specta_typescript::Number)]
    pub blobs_total: u64,
    #[specta(type = specta_typescript::Number)]
    pub bytes_done: u64,
    #[specta(type = specta_typescript::Number)]
    pub bytes_total: u64,
    /// Why it failed, in words (`Failed` only).
    pub error: Option<String>,
}

impl SyncProgress {
    pub fn at(phase: SyncPhase) -> Self {
        Self {
            phase,
            blobs_done: 0,
            blobs_total: 0,
            bytes_done: 0,
            bytes_total: 0,
            error: None,
        }
    }

    pub fn running(&self) -> bool {
        !matches!(self.phase, SyncPhase::Done | SyncPhase::Failed)
    }
}

/// Most files named in one report; `files_total` has the real number.
pub const MAX_FILES: usize = 200;

/// What a node says about one branch folder it holds. Everything not listed here is synced.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct BranchSync {
    pub project_id: ProjectId,
    pub branch: String,
    /// Files changed since the last snapshot the Hub took, at most [`MAX_FILES`].
    pub files: Vec<ChangedFile>,
    pub files_total: u32,
    /// Commits of the branch that are not on the Hub yet (0 when it is pushed).
    pub unpushed_commits: u32,
    /// Something changed in the folder that this report does not account for yet (a sync is
    /// about to look at it).
    pub waiting: bool,
    /// The Hub could not be reached when the work was last recorded: it only exists on the node.
    pub recorded_offline: bool,
    pub progress: Option<SyncProgress>,
    /// When the folder was last known to be the same on the Hub (Unix ms).
    #[specta(type = Option<specta_typescript::Number>)]
    pub synced_at: Option<i64>,
}

impl BranchSync {
    /// Whether anything is not on the Hub.
    pub fn unsynced(&self) -> bool {
        self.files_total > 0 || self.unpushed_commits > 0 || self.waiting || self.recorded_offline
    }
}

/// `GET /projects/{id}/branch-sync`: one per branch whose folder some node reported on and
/// that node still holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct BranchSyncView {
    pub node_id: NodeId,
    pub node_name: String,
    /// When the node is offline the state is what it said before.
    pub node_online: bool,
    #[specta(type = specta_typescript::Number)]
    pub node_last_seen: i64,
    pub sync: BranchSync,
}
